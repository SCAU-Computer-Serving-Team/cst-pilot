import { Button } from "@heroui/react";
import { ArrowUp, ChevronDown, ChevronUp, CornerDownRight, GripVertical, Pause, Pencil, Trash2 } from "lucide-react";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { apiJson, sessionPath } from "../data/api";
import type { InboxSnapshot } from "../data/web-state";
import { KbdFocusOverlay, type KeyboardFocusTone, useKeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { resolveListNavKey, resolveToolbarNavKey } from "../shell/keyboard-navigation";
import { readDurationMs, readEasing } from "../shell/motion-tokens";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { ActionTooltip } from "../shell/tooltip-group";
import { useFlipList } from "../shell/use-flip-list";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { isSteeringQueueItem, visibleQueueItems } from "./conversation-parts";
import { acceptNewerQueue, reconcilePendingOrder } from "./queue-reorder";
import { RunningLight } from "./running-light";

type QueuePresence = "closed" | "entering" | "open" | "exiting";

function prefersReducedMotion(): boolean {
	return (
		typeof window !== "undefined" &&
		typeof window.matchMedia === "function" &&
		window.matchMedia("(prefers-reduced-motion: reduce)").matches
	);
}

export const EDIT_QUEUE_ITEM_EVENT = "cst-pilot:edit-queue-item";

export type EditQueueItemDetail = {
	sessionId: string;
	itemId: string;
	version: number;
	text: string;
	skill?: string;
	images: InboxSnapshot["items"][number]["images"];
	refresh: () => Promise<void>;
};

export function QueuePanel({
	id,
	queue,
	suppressedIds,
	disabled = false,
	refresh,
}: {
	id: string;
	queue: InboxSnapshot;
	suppressedIds?: ReadonlySet<string>;
	disabled?: boolean;
	refresh: () => Promise<void>;
}) {
	const [error, setError] = useState("");
	const [busy, setBusy] = useState(false);
	const busyRef = useRef(false);
	const locked = busy || disabled;
	const [confirmedQueue, setConfirmedQueue] = useState<InboxSnapshot>(queue);
	const confirmedSessionRef = useRef(id);
	const confirmedQueueRef = useRef<InboxSnapshot>(queue);
	const [optimisticSteerIds, setOptimisticSteerIds] = useState<string[]>([]);
	if (confirmedSessionRef.current !== id) {
		confirmedSessionRef.current = id;
		confirmedQueueRef.current = queue;
		if (confirmedQueue !== queue) setConfirmedQueue(queue);
		if (optimisticSteerIds.length) setOptimisticSteerIds([]);
	} else {
		const merged = acceptNewerQueue(confirmedQueueRef.current, queue);
		if (merged !== confirmedQueueRef.current) {
			confirmedQueueRef.current = merged;
			if (confirmedQueue !== merged) setConfirmedQueue(merged);
		}
	}
	const [optimisticOrder, setOptimisticOrder] = useState<string[] | null>(null);
	const pendingOrderRef = useRef<string[] | null>(null);
	const listRef = useRef<HTMLDivElement>(null);
	const itemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const kbdStyle = useKeyboardFocusStyle();
	const [kbdActive, setKbdActive] = useState(false);
	const [activeRowId, setActiveRowId] = useState<string | null>(null);
	const [activeTargetId, setActiveTargetId] = useState<string | null>(null);
	const [activeTone, setActiveTone] = useState<KeyboardFocusTone>("accent");
	const [draggingId, setDraggingId] = useState<string | null>(null);
	const [dragOverId, setDragOverId] = useState<string | null>(null);
	const clearKbd = useCallback(() => setKbdActive(false), []);
	usePointerMutex(kbdActive, clearKbd);
	const shell = useWorkspaceShell();
	const effectiveQueue = confirmedQueue;
	const optimisticSteerSet = optimisticSteerIds.length ? new Set(optimisticSteerIds) : null;
	const projectedItems = optimisticSteerSet
		? effectiveQueue.items.map((item) =>
				optimisticSteerSet.has(item.id) && item.status === "pending"
					? { ...item, delivery: "steer" as const, status: "delivering" as const }
					: item,
			)
		: effectiveQueue.items;
	const rawPending = visibleQueueItems(projectedItems).filter((item) => !suppressedIds?.has(item.id));
	const pending = (() => {
		if (!optimisticOrder) return rawPending;
		const byId = new Map(rawPending.map((item) => [item.id, item]));
		const reordered = optimisticOrder
			.map((itemId) => byId.get(itemId))
			.filter((item): item is (typeof rawPending)[number] => Boolean(item));
		let slot = 0;
		return rawPending.map((item) => {
			if (item.status === "pending" && item.delivery === "queue" && slot < reordered.length) {
				return reordered[slot++];
			}
			return item;
		});
	})();
	const hasSteering = pending.some(isSteeringQueueItem);
	const queuedIds = pending
		.filter((item) => item.status === "pending" && item.delivery === "queue")
		.map((item) => item.id);
	const queueFlip = useFlipList(pending.map((item) => item.id).join("|"));
	const revealRef = useRef<HTMLDivElement>(null);
	const panelRef = useRef<HTMLElement>(null);
	const prevPresenceSessionRef = useRef(id);
	const snapNextRef = useRef(true);
	const lastRevealHRef = useRef(0);
	const knownIdsRef = useRef<Set<string>>(new Set(pending.map((item) => item.id)));
	const exitSnapshotRef = useRef<{
		items: typeof pending;
		paused: boolean;
		hasSteering: boolean;
	} | null>(
		pending.length > 0
			? {
					items: pending,
					paused: effectiveQueue.paused,
					hasSteering,
				}
			: null,
	);
	const [presence, setPresence] = useState<QueuePresence>(() => (pending.length > 0 ? "open" : "closed"));

	let effectivePresence = presence;
	if (prevPresenceSessionRef.current !== id) {
		prevPresenceSessionRef.current = id;
		snapNextRef.current = true;
		lastRevealHRef.current = 0;
		knownIdsRef.current = new Set(pending.map((item) => item.id));
		exitSnapshotRef.current =
			pending.length > 0
				? {
						items: pending,
						paused: effectiveQueue.paused,
						hasSteering,
					}
				: null;
		const nextPresence: QueuePresence = pending.length > 0 ? "open" : "closed";
		effectivePresence = nextPresence;
		if (presence !== nextPresence) setPresence(nextPresence);
	} else if (pending.length > 0) {
		exitSnapshotRef.current = {
			items: pending,
			paused: effectiveQueue.paused,
			hasSteering,
		};
		if (presence === "closed") {
			const nextPresence: QueuePresence = snapNextRef.current || prefersReducedMotion() ? "open" : "entering";
			effectivePresence = nextPresence;
			setPresence(nextPresence);
		} else if (presence === "exiting") {
			effectivePresence = "open";
			setPresence("open");
		}
	} else if (presence === "open" || presence === "entering") {
		if (prefersReducedMotion() || !exitSnapshotRef.current) {
			exitSnapshotRef.current = null;
			effectivePresence = "closed";
			setPresence("closed");
		} else {
			effectivePresence = "exiting";
			setPresence("exiting");
		}
	}

	const mounted = effectivePresence !== "closed";
	const isExiting = effectivePresence === "exiting";
	useSmoothWheel(panelRef, { attachKey: mounted });
	const displayItems =
		pending.length > 0 ? pending : isExiting && exitSnapshotRef.current ? exitSnapshotRef.current.items : [];
	const displayPaused = pending.length > 0 ? effectiveQueue.paused : (exitSnapshotRef.current?.paused ?? false);
	const displayHasSteering = pending.length > 0 ? hasSteering : false;
	const displayError = pending.length > 0 ? error : "";
	const pendingOrderKey = pending.map((item) => item.id).join("|");

	// biome-ignore lint/correctness/useExhaustiveDependencies: 依赖展示列表长度、错误文本与暂停状态驱动容器高度平滑伸缩。
	useLayoutEffect(() => {
		if (!mounted) {
			lastRevealHRef.current = 0;
			snapNextRef.current = false;
			knownIdsRef.current.clear();
			return;
		}
		const revealEl = revealRef.current;
		const panelEl = panelRef.current;
		if (!revealEl || !panelEl) return;
		const reduced = prefersReducedMotion();

		if (effectivePresence === "exiting") {
			revealEl.dataset.sizing = reduced ? "instant" : "active";
			revealEl.style.setProperty("--queue-reveal-h", "0px");
			lastRevealHRef.current = 0;
			if (reduced) {
				exitSnapshotRef.current = null;
				setPresence("closed");
				return;
			}
			let finished = false;
			const finish = () => {
				if (finished) return;
				finished = true;
				exitSnapshotRef.current = null;
				setPresence("closed");
			};
			const onTransitionEnd = (event: TransitionEvent) => {
				if (event.target === revealEl && event.propertyName === "height") finish();
			};
			revealEl.addEventListener("transitionend", onTransitionEnd);
			const timer = window.setTimeout(finish, 260);
			return () => {
				window.clearTimeout(timer);
				revealEl.removeEventListener("transitionend", onTransitionEnd);
			};
		}

		const targetH = Math.ceil(panelEl.offsetHeight);
		if (effectivePresence === "entering") {
			if (reduced) {
				revealEl.dataset.sizing = "instant";
				revealEl.style.setProperty("--queue-reveal-h", `${targetH}px`);
				lastRevealHRef.current = targetH;
				snapNextRef.current = false;
				setPresence("open");
				return;
			}
			revealEl.dataset.sizing = "instant";
			revealEl.style.setProperty("--queue-reveal-h", "0px");
			void revealEl.offsetHeight;
			let cancelled = false;
			const frame = window.requestAnimationFrame(() => {
				if (cancelled) return;
				const latestH = Math.ceil(panelEl.offsetHeight);
				revealEl.dataset.sizing = "active";
				revealEl.style.setProperty("--queue-reveal-h", `${latestH}px`);
				lastRevealHRef.current = latestH;
				snapNextRef.current = false;
				setPresence("open");
			});
			return () => {
				cancelled = true;
				window.cancelAnimationFrame(frame);
			};
		}

		const instant = snapNextRef.current || reduced;
		snapNextRef.current = false;
		if (instant) {
			revealEl.dataset.sizing = "instant";
			revealEl.style.setProperty("--queue-reveal-h", `${targetH}px`);
			void revealEl.offsetHeight;
			revealEl.dataset.sizing = "active";
		} else if (Math.abs(lastRevealHRef.current - targetH) > 0.5) {
			revealEl.dataset.sizing = "active";
			revealEl.style.setProperty("--queue-reveal-h", `${targetH}px`);
		}
		lastRevealHRef.current = targetH;
	}, [mounted, effectivePresence, id, pendingOrderKey, displayPaused, displayError]);

	useEffect(() => {
		if (effectivePresence !== "open") return;
		const revealEl = revealRef.current;
		const panelEl = panelRef.current;
		if (!revealEl || !panelEl || typeof ResizeObserver === "undefined") return;
		let lastW = Math.floor(panelEl.offsetWidth);
		const ro = new ResizeObserver(() => {
			const nextW = Math.floor(panelEl.offsetWidth);
			const nextH = Math.ceil(panelEl.offsetHeight);
			if (nextW !== lastW) {
				lastW = nextW;
				lastRevealHRef.current = nextH;
				revealEl.dataset.sizing = "instant";
				revealEl.style.setProperty("--queue-reveal-h", `${nextH}px`);
				void revealEl.offsetHeight;
				revealEl.dataset.sizing = "active";
				return;
			}
			if (Math.abs(lastRevealHRef.current - nextH) > 0.5) {
				lastRevealHRef.current = nextH;
				revealEl.dataset.sizing = prefersReducedMotion() ? "instant" : "active";
				revealEl.style.setProperty("--queue-reveal-h", `${nextH}px`);
			}
		});
		ro.observe(panelEl);
		return () => ro.disconnect();
	}, [effectivePresence]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: 依赖排队项序列为新增行播放 180ms 淡入上浮入场。
	useLayoutEffect(() => {
		if (!mounted || isExiting) return;
		const reduced = prefersReducedMotion();
		const known = knownIdsRef.current;
		if (!reduced && !snapNextRef.current && pending.length > 0) {
			const duration = readDurationMs(document.documentElement, "--flip-enter", 180);
			const easing = readEasing(document.documentElement, "--ease-out", "cubic-bezier(0.22, 1, 0.36, 1)");
			for (const item of pending) {
				if (known.has(item.id)) continue;
				const el = itemRefs.current.get(`row:${item.id}`);
				if (el && typeof el.animate === "function") {
					el.animate(
						[
							{ opacity: 0, transform: "translate3d(0, 6px, 0)" },
							{ opacity: 1, transform: "translate3d(0, 0, 0)" },
						],
						{ duration, easing },
					);
				}
			}
		}
		knownIdsRef.current = new Set(pending.map((item) => item.id));
	}, [id, pendingOrderKey, mounted, isExiting]);

	if (!mounted || !displayItems.length) return null;
	async function flushReorder(initialIds: string[]) {
		if (disabled) return;
		queueFlip.capture();
		if (busyRef.current) {
			pendingOrderRef.current = initialIds;
			setOptimisticOrder(initialIds);
			return;
		}
		busyRef.current = true;
		setBusy(true);
		pendingOrderRef.current = initialIds;
		try {
			while (pendingOrderRef.current) {
				const desired = pendingOrderRef.current;
				pendingOrderRef.current = null;
				const reconciled = reconcilePendingOrder(confirmedQueueRef.current, desired, suppressedIds);
				if (!reconciled) {
					setOptimisticOrder(null);
					continue;
				}
				setOptimisticOrder(reconciled);
				const res = await apiJson<{ queue?: InboxSnapshot }>(sessionPath(id, "/queue/order"), {
					method: "PUT",
					body: { version: confirmedQueueRef.current.version, ids: reconciled },
				});
				const accepted = acceptNewerQueue(confirmedQueueRef.current, res?.queue);
				if (accepted !== confirmedQueueRef.current) {
					confirmedQueueRef.current = accepted;
					setConfirmedQueue(accepted);
				}
				setError("");
				if (!pendingOrderRef.current) {
					await refresh();
					// Re-check if another rapid Alt+Up/Down arrived during refresh!
					if (!pendingOrderRef.current) {
						setOptimisticOrder(null);
					}
				}
			}
		} catch (cause) {
			pendingOrderRef.current = null;
			setOptimisticOrder(null);
			setError(cause instanceof Error ? cause.message : "队列更新失败");
			await refresh();
		} finally {
			busyRef.current = false;
			setBusy(false);
		}
	}
	async function change(
		path: string,
		method: "PATCH" | "DELETE" | "POST" | "PUT",
		body: object,
		optimisticSteerItemId?: string,
	) {
		if (busyRef.current || disabled) return;
		queueFlip.capture();
		busyRef.current = true;
		setBusy(true);
		if (optimisticSteerItemId) {
			setOptimisticSteerIds((prev) =>
				prev.includes(optimisticSteerItemId) ? prev : [...prev, optimisticSteerItemId],
			);
		}
		try {
			const res = await apiJson<{ queue?: InboxSnapshot }>(sessionPath(id, `/${path}`), {
				method,
				body: { version: confirmedQueueRef.current.version, ...body },
			});
			const accepted = acceptNewerQueue(confirmedQueueRef.current, res?.queue);
			if (accepted !== confirmedQueueRef.current) {
				confirmedQueueRef.current = accepted;
				setConfirmedQueue(accepted);
			}
			setError("");
			await refresh();
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "队列更新失败");
			await refresh();
		} finally {
			if (optimisticSteerItemId) {
				setOptimisticSteerIds((prev) => prev.filter((itemId) => itemId !== optimisticSteerItemId));
			}
			busyRef.current = false;
			setBusy(false);
		}
	}
	function handleRowKeyDown(
		event: ReactKeyboardEvent<HTMLDivElement>,
		itemIndex: number,
		itemId: string,
		draggable: boolean,
	) {
		if (event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (
			event.altKey &&
			!event.ctrlKey &&
			!event.metaKey &&
			!event.shiftKey &&
			(event.key === "ArrowUp" || event.key === "ArrowDown")
		) {
			if (!draggable || disabled) return;
			const pos = queuedIds.indexOf(itemId);
			const nextPos = event.key === "ArrowUp" ? pos - 1 : pos + 1;
			if (pos < 0 || nextPos < 0 || nextPos >= queuedIds.length) return;
			event.preventDefault();
			const ids = [...queuedIds];
			[ids[pos], ids[nextPos]] = [ids[nextPos], ids[pos]];
			setKbdActive(true);
			setActiveRowId(itemId);
			setActiveTargetId(`row:${itemId}`);
			setActiveTone("accent");
			void flushReorder(ids);
			return;
		}
		if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
			const buttons = Array.from(
				event.currentTarget.querySelectorAll<HTMLButtonElement>(".queue-item-actions button:not(:disabled)"),
			);
			if (!buttons.length) return;
			const focusedIdx = buttons.indexOf(document.activeElement as HTMLButtonElement);
			if (focusedIdx < 0) {
				if (event.key === "ArrowRight") {
					event.preventDefault();
					setKbdActive(true);
					buttons[0]?.focus({ preventScroll: true });
				}
				return;
			}
			const nextBtn = resolveToolbarNavKey(
				{
					key: event.key,
					defaultPrevented: event.defaultPrevented,
					isComposing: event.nativeEvent.isComposing,
					keyCode: event.keyCode,
					ctrlKey: event.ctrlKey,
					metaKey: event.metaKey,
					altKey: event.altKey,
					shiftKey: event.shiftKey,
				},
				focusedIdx,
				buttons.length,
			);
			if (nextBtn !== null) {
				event.preventDefault();
				setKbdActive(true);
				if (event.key === "ArrowLeft" && focusedIdx === 0) {
					setActiveRowId(itemId);
					setActiveTargetId(`row:${itemId}`);
					setActiveTone("accent");
					event.currentTarget.focus({ preventScroll: true });
				} else {
					buttons[nextBtn]?.focus({ preventScroll: true });
				}
			}
			return;
		}
		const nextRow = resolveListNavKey(
			{
				key: event.key,
				defaultPrevented: event.defaultPrevented,
				isComposing: event.nativeEvent.isComposing,
				keyCode: event.keyCode,
				ctrlKey: event.ctrlKey,
				metaKey: event.metaKey,
				altKey: event.altKey,
				shiftKey: event.shiftKey,
			},
			itemIndex,
			pending.length,
		);
		if (nextRow !== null && nextRow !== itemIndex) {
			event.preventDefault();
			const target = pending[nextRow];
			if (target) {
				setKbdActive(true);
				setActiveRowId(target.id);
				setActiveTargetId(`row:${target.id}`);
				setActiveTone("accent");
				itemRefs.current.get(`row:${target.id}`)?.focus({ preventScroll: true });
			}
		}
	}
	const validTargetId =
		!isExiting && kbdActive && activeTargetId && itemRefs.current.has(activeTargetId) ? activeTargetId : null;
	return (
		<div
			ref={revealRef}
			className="queue-reveal"
			data-presence={effectivePresence}
			aria-hidden={isExiting || undefined}
		>
			<section
				ref={panelRef}
				className="queue-panel"
				data-state={displayPaused ? "paused" : "queued"}
				data-kbd-active={validTargetId ? "true" : undefined}
				aria-label="排队消息"
				onBlur={(event) => {
					if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
						setKbdActive(false);
						setActiveTargetId(null);
						setActiveTone("accent");
					}
				}}
			>
				{displayPaused ? (
					<output className="queue-status queue-status--paused">
						<span className="queue-status-left">
							<Pause size={14} className="queue-status-icon" aria-hidden="true" />
							<span>排队已暂停（{displayItems.length} 条）· 发送新消息后继续</span>
						</span>
					</output>
				) : (
					<div className="queue-status">
						<span className="queue-status-count">排队 · {displayItems.length}</span>
						<span
							className="queue-status-slot"
							data-steering={displayHasSteering ? "true" : "false"}
							aria-live="polite"
						>
							<span className="queue-status-layer queue-status-idle" aria-hidden={displayHasSteering}>
								消息队列
							</span>
							<span className="queue-status-layer queue-status-steer" aria-hidden={!displayHasSteering}>
								<RunningLight active={displayHasSteering}>打断中</RunningLight>
							</span>
						</span>
					</div>
				)}
				<div
					ref={listRef}
					role="listbox"
					aria-label="排队消息列表"
					className="queue-list"
					style={{ position: "relative" }}
				>
					{displayItems.map((item, itemIndex) => {
						const isSteering = isSteeringQueueItem(item);
						const isFailed = item.status === "failed";
						const draggable = !isExiting && !isSteering && item.status === "pending" && item.delivery === "queue";
						const queuePos = draggable ? queuedIds.indexOf(item.id) : -1;
						const canMoveUp = draggable && queuedIds.length > 1 && queuePos > 0;
						const canMoveDown =
							draggable && queuedIds.length > 1 && queuePos >= 0 && queuePos + 1 < queuedIds.length;
						const encodedId = encodeURIComponent(item.id);
						const rowKey = `row:${item.id}`;
						const moveUpKey = `act:${item.id}:up`;
						const moveDownKey = `act:${item.id}:down`;
						const steerKey = `act:${item.id}:steer`;
						const editKey = `act:${item.id}:edit`;
						const deleteKey = `act:${item.id}:delete`;
						return (
							<div
								ref={(node) => {
									if (node) itemRefs.current.set(rowKey, node);
									else itemRefs.current.delete(rowKey);
									queueFlip.register(item.id)(node);
								}}
								className="queue-item"
								key={item.id}
								role="option"
								aria-selected={!isExiting && activeRowId === item.id}
								tabIndex={isExiting ? -1 : 0}
								data-status={item.status}
								data-steering={isSteering ? "true" : "false"}
								data-dragging={!isExiting && draggingId === item.id ? "true" : undefined}
								data-drag-over={
									!isExiting && dragOverId === item.id && draggingId !== item.id ? "true" : undefined
								}
								draggable={draggable && !locked}
								onFocus={(event) => {
									if (event.target !== event.currentTarget) return;
									setActiveRowId(item.id);
									setActiveTargetId(rowKey);
									setActiveTone("accent");
									if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
								}}
								onKeyDown={(event) => handleRowKeyDown(event, itemIndex, item.id, draggable)}
								onDragStart={(event) => {
									setDraggingId(item.id);
									event.dataTransfer.setData("text/plain", item.id);
									event.dataTransfer.effectAllowed = "move";
								}}
								onDragEnd={() => {
									setDraggingId(null);
									setDragOverId(null);
								}}
								onDragOver={(event) => {
									if (draggable && !locked) {
										event.preventDefault();
										if (dragOverId !== item.id) setDragOverId(item.id);
									}
								}}
								onDragLeave={() => {
									if (dragOverId === item.id) setDragOverId(null);
								}}
								onDrop={(event) => {
									event.preventDefault();
									setDraggingId(null);
									setDragOverId(null);
									if (!draggable || disabled) return;
									const source = event.dataTransfer.getData("text/plain");
									const ids = [...queuedIds];
									const from = ids.indexOf(source);
									const to = ids.indexOf(item.id);
									if (from < 0 || to < 0 || from === to) return;
									ids.splice(from, 1);
									ids.splice(to, 0, source);
									void flushReorder(ids);
								}}
							>
								{!isFailed && (
									<span className="queue-lead-morph" aria-hidden="true">
										<span className="queue-lead-grip">
											<GripVertical size={14} className="queue-grip" />
										</span>
										<span className="queue-lead-arrow">
											<CornerDownRight size={14} />
										</span>
									</span>
								)}
								<span className="queue-item-text">
									{isFailed && "投递失败 · "}
									{item.text || "图片消息"}
								</span>
								{isFailed ? (
									<span className="queue-item-actions">
										<ActionTooltip label="编辑" isDisabled={!!shell?.appActive}>
											<Button
												ref={(node) => {
													if (node) itemRefs.current.set(editKey, node);
													else itemRefs.current.delete(editKey);
												}}
												variant="ghost"
												isIconOnly
												isDisabled={locked}
												className="btn-icon xs-24"
												aria-label="编辑排队消息"
												onFocus={(event) => {
													setActiveRowId(item.id);
													setActiveTargetId(editKey);
													setActiveTone("accent");
													if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
												}}
												onPress={() => {
													window.dispatchEvent(
														new CustomEvent<EditQueueItemDetail>(EDIT_QUEUE_ITEM_EVENT, {
															detail: {
																sessionId: id,
																itemId: item.id,
																version: confirmedQueueRef.current.version,
																text: item.text,
																skill: item.skill,
																images: item.images,
																refresh,
															},
														}),
													);
												}}
											>
												<Pencil size={14} aria-hidden="true" />
											</Button>
										</ActionTooltip>
										<ActionTooltip label="删除" isDisabled={!!shell?.appActive}>
											<Button
												ref={(node) => {
													if (node) itemRefs.current.set(deleteKey, node);
													else itemRefs.current.delete(deleteKey);
												}}
												variant="ghost"
												isIconOnly
												isDisabled={locked}
												className="btn-icon xs-24"
												aria-label="删除排队消息"
												onFocus={(event) => {
													setActiveRowId(item.id);
													setActiveTargetId(deleteKey);
													setActiveTone("danger");
													if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
												}}
												onPress={() => void change(`queue/${encodedId}`, "DELETE", {})}
											>
												<Trash2 size={14} aria-hidden="true" />
											</Button>
										</ActionTooltip>
									</span>
								) : (
									<span className="queue-item-actions queue-item-actions-morph">
										<span className="queue-action-btns" aria-hidden={isSteering}>
											{canMoveUp && (
												<span className="queue-action-slot">
													<ActionTooltip label="上移" isDisabled={isSteering || !!shell?.appActive}>
														<Button
															ref={(node) => {
																if (node && !isSteering) itemRefs.current.set(moveUpKey, node);
																else itemRefs.current.delete(moveUpKey);
															}}
															variant="ghost"
															isIconOnly
															isDisabled={locked || isSteering}
															className="btn-icon xs-24"
															aria-label="上移排队消息"
															onFocus={(event) => {
																setActiveRowId(item.id);
																setActiveTargetId(moveUpKey);
																setActiveTone("accent");
																if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
															}}
															onPress={() => {
																itemRefs.current.get(rowKey)?.focus({ preventScroll: true });
																const ids = [...queuedIds];
																[ids[queuePos - 1], ids[queuePos]] = [
																	ids[queuePos]!,
																	ids[queuePos - 1]!,
																];
																void flushReorder(ids);
															}}
														>
															<ChevronUp size={14} aria-hidden="true" />
														</Button>
													</ActionTooltip>
												</span>
											)}
											{canMoveDown && (
												<span className="queue-action-slot">
													<ActionTooltip label="下移" isDisabled={isSteering || !!shell?.appActive}>
														<Button
															ref={(node) => {
																if (node && !isSteering) itemRefs.current.set(moveDownKey, node);
																else itemRefs.current.delete(moveDownKey);
															}}
															variant="ghost"
															isIconOnly
															isDisabled={locked || isSteering}
															className="btn-icon xs-24"
															aria-label="下移排队消息"
															onFocus={(event) => {
																setActiveRowId(item.id);
																setActiveTargetId(moveDownKey);
																setActiveTone("accent");
																if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
															}}
															onPress={() => {
																itemRefs.current.get(rowKey)?.focus({ preventScroll: true });
																const ids = [...queuedIds];
																[ids[queuePos], ids[queuePos + 1]] = [
																	ids[queuePos + 1]!,
																	ids[queuePos]!,
																];
																void flushReorder(ids);
															}}
														>
															<ChevronDown size={14} aria-hidden="true" />
														</Button>
													</ActionTooltip>
												</span>
											)}
											<span className="queue-action-slot">
												<ActionTooltip label="立即发送" isDisabled={isSteering || !!shell?.appActive}>
													<Button
														ref={(node) => {
															if (node && !isSteering) itemRefs.current.set(steerKey, node);
															else itemRefs.current.delete(steerKey);
														}}
														variant="ghost"
														isIconOnly
														isDisabled={locked || isSteering}
														className="btn-icon xs-24 queue-action-steer"
														aria-label="立即发送"
														onFocus={(event) => {
															setActiveRowId(item.id);
															setActiveTargetId(steerKey);
															setActiveTone("accent");
															if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
														}}
														onPress={() => void change(`queue/${encodedId}/steer`, "POST", {}, item.id)}
													>
														<ArrowUp size={18} aria-hidden="true" />
													</Button>
												</ActionTooltip>
											</span>
											<span className="queue-action-slot">
												<ActionTooltip label="编辑" isDisabled={isSteering || !!shell?.appActive}>
													<Button
														ref={(node) => {
															if (node && !isSteering) itemRefs.current.set(editKey, node);
															else itemRefs.current.delete(editKey);
														}}
														variant="ghost"
														isIconOnly
														isDisabled={locked || isSteering}
														className="btn-icon xs-24"
														aria-label="编辑排队消息"
														onFocus={(event) => {
															setActiveRowId(item.id);
															setActiveTargetId(editKey);
															setActiveTone("accent");
															if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
														}}
														onPress={() => {
															window.dispatchEvent(
																new CustomEvent<EditQueueItemDetail>(EDIT_QUEUE_ITEM_EVENT, {
																	detail: {
																		sessionId: id,
																		itemId: item.id,
																		version: confirmedQueueRef.current.version,
																		text: item.text,
																		skill: item.skill,
																		images: item.images,
																		refresh,
																	},
																}),
															);
														}}
													>
														<Pencil size={14} aria-hidden="true" />
													</Button>
												</ActionTooltip>
											</span>
											<span className="queue-action-slot">
												<ActionTooltip label="删除" isDisabled={isSteering || !!shell?.appActive}>
													<Button
														ref={(node) => {
															if (node && !isSteering) itemRefs.current.set(deleteKey, node);
															else itemRefs.current.delete(deleteKey);
														}}
														variant="ghost"
														isIconOnly
														isDisabled={locked || isSteering}
														className="btn-icon xs-24"
														aria-label="删除排队消息"
														onFocus={(event) => {
															setActiveRowId(item.id);
															setActiveTargetId(deleteKey);
															setActiveTone("danger");
															if (event.currentTarget.matches(":focus-visible")) setKbdActive(true);
														}}
														onPress={() => void change(`queue/${encodedId}`, "DELETE", {})}
													>
														<Trash2 size={14} aria-hidden="true" />
													</Button>
												</ActionTooltip>
											</span>
										</span>
										<span className="queue-steer-loader-wrap" aria-hidden={!isSteering}>
											<ActionTooltip label="待工具完成后切入" isDisabled={!isSteering || !!shell?.appActive}>
												<output className="queue-steer-loader-hit" aria-label="待工具完成后切入">
													<svg
														className="queue-steer-ring-spin"
														width="14"
														height="14"
														viewBox="0 0 14 14"
														aria-hidden="true"
													>
														<circle
															cx="7"
															cy="7"
															r="5.5"
															fill="none"
															stroke="var(--border-strong)"
															strokeWidth="2"
														/>
														<circle
															cx="7"
															cy="7"
															r="5.5"
															fill="none"
															stroke="var(--accent-solid)"
															strokeWidth="2"
															strokeDasharray="10.4 24.2"
															strokeLinecap="round"
															transform="rotate(-90 7 7)"
														/>
													</svg>
												</output>
											</ActionTooltip>
										</span>
									</span>
								)}
							</div>
						);
					})}
					<KbdFocusOverlay
						as="div"
						containerRef={listRef}
						itemRefs={itemRefs}
						targetId={validTargetId}
						style={kbdStyle}
						tone={activeTone}
						railPlacement="inside"
					/>
				</div>
				{displayError && (
					<p role="alert" className="queue-error-text">
						{displayError} · 已重新读取队列，请重试。
					</p>
				)}
			</section>
		</div>
	);
}
