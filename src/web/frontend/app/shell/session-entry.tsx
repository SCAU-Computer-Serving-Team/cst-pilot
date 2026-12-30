import { Check, Ellipsis } from "lucide-react";
import {
	type CSSProperties,
	type KeyboardEvent,
	type MouseEvent,
	type PointerEvent,
	type TouchEvent,
	useCallback,
	useEffect,
	useRef,
} from "react";
import { Link } from "react-router";
import { useFloatingCaptures } from "../capture/floating-capture-context";
import { prefetchSessionDetail } from "../data/web-state";
import type { SessionItem } from "./session-actions";
import { displaySessionTitle } from "./session-list";
import { SessionTitleMotion } from "./session-title-motion";
import { useWorkspaceShell } from "./workspace-shell-context";

const LONG_PRESS_MS = 450;
const MOVE_TOLERANCE_PX = 10;
const HOVER_PREFETCH_DELAY_MS = 80;

export function SessionEntry({
	session,
	active,
	managing,
	selected,
	disabled,
	inactive = false,
	preview,
	index,
	viewTransition,
	showMoreButton = false,
	completedUnread = false,
	renaming = false,
	menuOpen = false,
	onToggle,
	onNavigate,
	onOpenMenu,
}: {
	session: SessionItem;
	active: boolean;
	managing: boolean;
	selected: boolean;
	disabled: boolean;
	inactive?: boolean;
	preview: boolean;
	index: number;
	viewTransition?: boolean;
	showMoreButton?: boolean;
	completedUnread?: boolean;
	renaming?: boolean;
	menuOpen?: boolean;
	onToggle: () => void;
	onNavigate?: (event: MouseEvent<HTMLAnchorElement>) => void;
	onOpenMenu: (x: number, y: number, toggle?: boolean) => void;
}) {
	const rowRef = useRef<HTMLDivElement>(null);
	const timerRef = useRef<number | null>(null);
	const prefetchTimerRef = useRef<number | null>(null);
	const originRef = useRef<{ x: number; y: number } | null>(null);
	const suppressClickRef = useRef(false);
	const floatingCaptures = useFloatingCaptures();
	const shell = useWorkspaceShell();
	const canReceiveCaptureDrop = !managing && !preview && !disabled;
	const canHoverPrefetch = !managing && !preview && !active && !disabled && !inactive;
	const captureDropActive = canReceiveCaptureDrop && floatingCaptures?.hoveredDropSessionId === session.id;

	const cancelLongPress = useCallback(() => {
		if (timerRef.current !== null) {
			window.clearTimeout(timerRef.current);
			timerRef.current = null;
		}
		originRef.current = null;
	}, []);

	const cancelPrefetch = useCallback(() => {
		if (prefetchTimerRef.current !== null) {
			window.clearTimeout(prefetchTimerRef.current);
			prefetchTimerRef.current = null;
		}
	}, []);

	const schedulePrefetch = useCallback(() => {
		if (!canHoverPrefetch) return;
		cancelPrefetch();
		prefetchTimerRef.current = window.setTimeout(() => {
			prefetchTimerRef.current = null;
			prefetchSessionDetail(session.id);
		}, HOVER_PREFETCH_DELAY_MS);
	}, [canHoverPrefetch, cancelPrefetch, session.id]);

	useEffect(
		() => () => {
			cancelLongPress();
			cancelPrefetch();
		},
		[cancelLongPress, cancelPrefetch],
	);
	// 切换批量管理、禁用、折叠隐藏或预览状态时立即取消挂起的长按与悬停预取。
	useEffect(() => {
		if (managing || disabled || inactive || preview) cancelLongPress();
		if (!canHoverPrefetch) cancelPrefetch();
	}, [managing, disabled, inactive, preview, canHoverPrefetch, cancelLongPress, cancelPrefetch]);

	function startLongPress(x: number, y: number) {
		if (disabled || inactive || preview) return;
		cancelLongPress();
		suppressClickRef.current = false;
		originRef.current = { x, y };
		timerRef.current = window.setTimeout(() => {
			timerRef.current = null;
			if (!rowRef.current || rowRef.current.closest("[inert]")) return;
			suppressClickRef.current = true;
			onOpenMenu(x, y);
		}, LONG_PRESS_MS);
	}

	function checkMove(x: number, y: number) {
		if (timerRef.current === null || !originRef.current) return;
		if (Math.hypot(x - originRef.current.x, y - originRef.current.y) > MOVE_TOLERANCE_PX) {
			cancelLongPress();
		}
	}

	function handlePointerDown(event: PointerEvent<HTMLElement>) {
		if (event.pointerType === "touch") startLongPress(event.clientX, event.clientY);
	}

	function handlePointerMove(event: PointerEvent<HTMLElement>) {
		if (event.pointerType === "touch") checkMove(event.clientX, event.clientY);
	}

	function handleTouchStart(event: TouchEvent<HTMLElement>) {
		const touch = event.touches[0];
		if (touch && timerRef.current === null) startLongPress(touch.clientX, touch.clientY);
	}

	function handleTouchMove(event: TouchEvent<HTMLElement>) {
		const touch = event.touches[0];
		if (touch) checkMove(touch.clientX, touch.clientY);
	}

	function handleContextMenu(event: MouseEvent<HTMLElement>) {
		event.preventDefault();
		cancelLongPress();
		onOpenMenu(event.clientX, event.clientY);
	}

	function handleKeyDown(event: KeyboardEvent<HTMLElement>) {
		if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
			event.preventDefault();
			cancelLongPress();
			const rect = event.currentTarget.getBoundingClientRect();
			onOpenMenu(rect.left + Math.min(48, rect.width / 2), rect.bottom);
		}
	}

	const optimisticTitle = !preview ? shell?.aiRenameOptimisticTitles.get(session.id) : undefined;
	const title = displaySessionTitle(optimisticTitle ?? session.title);
	const showRenaming = !managing && renaming;
	const reveal = !managing && !preview && !showRenaming ? shell?.aiRenameReveals.get(session.id) : undefined;
	const handleRevealDone = useCallback(() => {
		shell?.clearAiRenameReveal(session.id);
	}, [shell, session.id]);
	const showUnreadDot = !managing && !active && !captureDropActive && !showRenaming && completedUnread;
	return (
		<div
			ref={rowRef}
			className="sidebar-session-row"
			data-menu-open={menuOpen || undefined}
			data-active={(!managing && active) || undefined}
			data-ai-renaming={showRenaming || undefined}
			data-capture-drop-session-id={canReceiveCaptureDrop ? session.id : undefined}
			data-capture-drop={captureDropActive || undefined}
			style={{ "--startup-row": Math.min(index + 1, 11) } as CSSProperties}
		>
			{/* 持久视觉层：管理模式切换时不销毁 DOM，保证 240ms 勾选与文本滑移过渡执行 */}
			<div
				className={`sidebar-session-visual ${managing ? "sidebar-session-visual--select" : active ? "selected" : ""}`}
				data-selected={(managing && selected) || undefined}
				data-disabled={(managing && disabled) || undefined}
				aria-hidden="true"
			>
				<span className="session-check-control">
					<Check size={12} />
				</span>
				<span className="sidebar-selection-text">
					<SessionTitleMotion
						title={title}
						renaming={showRenaming}
						reveal={reveal}
						onRevealDone={handleRevealDone}
					/>
				</span>
				{captureDropActive && <span className="sidebar-capture-drop-hint">松开插入</span>}
			</div>
			{managing ? (
				<label
					className="sidebar-session sidebar-session-select sidebar-session-hit"
					data-session-id={session.id}
					data-selected={selected || undefined}
					data-disabled={disabled || undefined}
					title={title}
					onPointerDown={handlePointerDown}
					onPointerMove={handlePointerMove}
					onPointerUp={cancelLongPress}
					onPointerCancel={cancelLongPress}
					onTouchStart={handleTouchStart}
					onTouchMove={handleTouchMove}
					onTouchEnd={cancelLongPress}
					onTouchCancel={cancelLongPress}
					onContextMenu={handleContextMenu}
					onKeyDown={handleKeyDown}
					onClick={(event) => {
						if (suppressClickRef.current) {
							event.preventDefault();
							event.stopPropagation();
							suppressClickRef.current = false;
						}
					}}
				>
					<input
						className="session-native-check"
						type="checkbox"
						aria-label={title}
						checked={selected}
						disabled={disabled}
						onChange={() => {
							if (suppressClickRef.current) {
								suppressClickRef.current = false;
								return;
							}
							onToggle();
						}}
					/>
				</label>
			) : (
				<>
					<Link
						className={`sidebar-session sidebar-session-hit ${active ? "selected" : ""}`}
						data-session-id={session.id}
						aria-current={active ? "page" : undefined}
						aria-busy={showRenaming || undefined}
						to={`/s/${session.id}${preview ? "?preview=1" : ""}`}
						viewTransition={viewTransition}
						title={showRenaming ? `${title}（正在生成标题…）` : title}
						onPointerEnter={(event) => {
							if (event.pointerType !== "touch") schedulePrefetch();
						}}
						onPointerLeave={cancelPrefetch}
						onFocus={schedulePrefetch}
						onBlur={cancelPrefetch}
						onPointerDown={(event) => {
							cancelPrefetch();
							handlePointerDown(event);
						}}
						onPointerMove={handlePointerMove}
						onPointerUp={cancelLongPress}
						onPointerCancel={cancelLongPress}
						onTouchStart={handleTouchStart}
						onTouchMove={handleTouchMove}
						onTouchEnd={cancelLongPress}
						onTouchCancel={cancelLongPress}
						onContextMenu={handleContextMenu}
						onKeyDown={handleKeyDown}
						onClick={(event) => {
							if (suppressClickRef.current) {
								event.preventDefault();
								event.stopPropagation();
								suppressClickRef.current = false;
								return;
							}
							onNavigate?.(event);
						}}
					>
						<span className="sidebar-session-sr">
							{showRenaming ? `${title}（正在生成标题）` : showUnreadDot ? `${title}（已完成）` : title}
						</span>
					</Link>
					{showUnreadDot && <span className="sidebar-session-unread-dot" aria-hidden="true" />}
					{showMoreButton && !preview && (
						<button
							type="button"
							className="btn-icon xs-24 sidebar-session-more"
							data-menu-trigger-id={session.id}
							aria-label={`会话操作：${title}`}
							aria-haspopup="menu"
							aria-expanded={menuOpen}
							onClick={(event) => {
								event.stopPropagation();
								const bounds = event.currentTarget.getBoundingClientRect();
								onOpenMenu(bounds.left, bounds.bottom + 4, true);
							}}
						>
							<Ellipsis size={14} aria-hidden="true" />
						</button>
					)}
				</>
			)}
		</div>
	);
}
