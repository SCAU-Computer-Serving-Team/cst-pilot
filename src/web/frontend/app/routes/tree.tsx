import { Label, ListBox, Select } from "@heroui/react";
import {
	Bot,
	Check,
	ChevronDown,
	ChevronRight,
	ChevronsDownUp,
	ChevronsUpDown,
	CircleAlert,
	Copy,
	CornerUpLeft,
	GitBranch,
	HardDrive,
	Info,
	Minimize2,
	PencilLine,
	Search,
	Sparkles,
	Tag,
	User,
	Wrench,
	X,
} from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import { draftKey } from "../composer/drafts";
import { apiJson, sessionPath } from "../data/api";
import { invalidateCachedSessionDetail, useSessionTitle, useSessionTree } from "../data/web-state";
import { focusableElements, resolveDialogTabTarget } from "../shell/dialog-focus";
import { IconSwap } from "../shell/icon-swap";
import { KbdFocusOverlay, useKeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { isNavigationKeyEvent, scrollRowIntoView } from "../shell/keyboard-navigation";
import { Notification } from "../shell/notification";
import { usePanelDismiss } from "../shell/panel-dismiss";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { ActionTooltip } from "../shell/tooltip-group";
import { usePresenceExit } from "../shell/use-presence-exit";
import { SidebarHeaderToggle, useWorkspaceShell } from "../shell/workspace-shell-context";
import { branchSummaryHref } from "../tree/branch-summary";
import {
	applyFold,
	applyTreeLabelOverrides,
	buildVisibleTree,
	collectToolCalls,
	entryCopyText,
	foldable,
	LABEL_MAX_LENGTH,
	layoutTree,
	loadViewFilter,
	matchesSearch,
	type RowText,
	resolveVisibleLeafId,
	rowText,
	saveViewFilter,
	slotMark,
	type TreeNode,
	type TreeRow,
	VIEW_FILTERS,
	type ViewFilter,
	visibleTreeCursor,
} from "../tree/branch-tree";
import { sampleTree } from "../tree/branch-tree-sample";

const kindIcon = { user: User, assistant: Bot, tool: Wrench, info: Minimize2 } as const;

function RowIcon({ kind, summary }: { kind: RowText["kind"]; summary: boolean }) {
	const Icon = summary ? GitBranch : kindIcon[kind];
	return <Icon size={16} aria-hidden="true" className={`tree-icon tree-icon-${summary ? "summary" : kind}`} />;
}

/** 行前缀：每个缩进列一格，连接符列画方块，其余按 gutter 画竖线或留空。 */
function RowPrefix({ row }: { row: TreeRow }) {
	return (
		<>
			{Array.from({ length: row.displayIndent }, (_, column) => {
				const mark = slotMark(row, column);
				return (
					<span key={`${column}-${mark.kind}`} className="tree-slot" aria-hidden="true">
						{mark.kind === "square" && <span className="tree-square" />}
						{mark.kind === "line" && <span className="tree-line" />}
					</span>
				);
			})}
		</>
	);
}

export default function SessionTree() {
	const { sessionId } = useParams();
	return <SessionTreeView key={sessionId} sessionId={sessionId} />;
}

function SessionTreeView({ sessionId }: { sessionId?: string }) {
	const navigate = useNavigate();
	const [params] = useSearchParams();
	const preview = params.get("preview") === "1";
	const focusParam = params.get("focus")?.trim() || null;
	const focusKey = useLocation().key;
	const sample = useMemo(() => (preview ? sampleTree() : undefined), [preview]);
	const live = useSessionTree(preview ? undefined : sessionId);
	const tree = sample?.tree ?? live.tree;
	const leafId = sample?.leafId ?? live.leafId;
	const error = live.error;
	const refresh = live.refresh;
	const title = useSessionTitle(sessionId, preview ? "checkpoint4 UI 精修" : "会话", !preview);
	const [query, setQuery] = useState("");
	const [folded, setFolded] = useState<ReadonlySet<string>>(new Set());
	const [filter, setFilter] = useState<ViewFilter>(() => (focusParam ? "all" : loadViewFilter()));
	// 视图过滤下拉弹层打开中：Esc 先关弹层，不退出树页。
	const [filterOpen, setFilterOpen] = useState(false);
	const filterTriggerRef = useRef<HTMLButtonElement>(null);
	usePanelDismiss(filterOpen, () => setFilterOpen(false), undefined, filterTriggerRef);
	const [choice, setChoice] = useState("");
	const choicePresence = usePresenceExit(choice || null);
	// 键盘光标在三个选项间的位置；对话框打开时重置。
	const [choiceIndex, setChoiceIndex] = useState(0);
	const choiceDialogRef = useRef<HTMLDivElement>(null);
	const [labelOverrides, setLabelOverrides] = useState<Map<string, string | null>>(() => new Map());
	const [editingLabel, setEditingLabel] = useState<{ entryId: string; initial: string } | null>(null);
	const labelPresence = usePresenceExit(editingLabel);
	const [labelDraft, setLabelDraft] = useState("");
	const [labelSaving, setLabelSaving] = useState(false);
	const [labelError, setLabelError] = useState("");
	const labelDialogRef = useRef<HTMLDivElement>(null);
	const labelInputRef = useRef<HTMLInputElement>(null);
	const [copiedRowId, setCopiedRowId] = useState<string | null>(null);
	const copyResetTimerRef = useRef<number | null>(null);
	const shell = useWorkspaceShell();
	useEffect(() => {
		if (!shell?.appActive) return;
		setChoice("");
		setEditingLabel(null);
		setFilterOpen(false);
	}, [shell?.appActive]);
	useEffect(() => {
		return () => {
			if (copyResetTimerRef.current !== null) {
				window.clearTimeout(copyResetTimerRef.current);
				copyResetTimerRef.current = null;
			}
		};
	}, []);
	useEffect(() => {
		if (!preview && live.tree) {
			setLabelOverrides((current) => (current.size ? new Map() : current));
		}
	}, [live.tree, preview]);
	const [toast, setToast] = useState("");
	const [toastKey, setToastKey] = useState(0);
	const showToast = useCallback((message: string) => {
		setToast(message);
		setToastKey((n) => n + 1);
	}, []);
	const [actionError, setActionError] = useState("");
	// 未指定条目时跟随当前叶；带 ?focus= 时自动定位目标节点。
	const [cursorId, setCursorId] = useState<string | null>(() => focusParam);
	const [kbdActive, setKbdActive] = useState(() => Boolean(focusParam));
	const appliedFocusRef = useRef<string | null>(null);
	useEffect(() => {
		if (!focusParam || appliedFocusRef.current === focusKey) return;
		appliedFocusRef.current = focusKey;
		setQuery("");
		setFilter("all");
		setFolded(new Set());
		setCursorId(focusParam);
		setKbdActive(true);
	}, [focusKey, focusParam]);
	const clearKeyboard = useCallback(() => setKbdActive(false), []);
	const kbdStyle = useKeyboardFocusStyle();
	const listRef = useRef<HTMLUListElement>(null);
	useSmoothWheel(listRef);
	const rowRefs = useRef(new Map<string, HTMLLIElement>());
	const initialLeafScrolled = useRef(false);
	useLayoutEffect(() => {
		if (!preview) listRef.current?.focus({ preventScroll: true });
	}, [preview]);
	// 选中一行：当前叶位置不变时只给消息弹窗，否则打开选择对话框。
	const selectRow = useCallback(
		(id: string) => {
			if (preview || jumpingRef.current) return;
			if (id === leafId) showToast("你已经在本消息处");
			else setChoice(id);
		},
		[preview, leafId, showToast],
	);
	const jumpRevision = useRef(0);
	const jumpingRef = useRef(false);
	// biome-ignore lint/correctness/useExhaustiveDependencies: 路由或通道变化时废弃上次导航的回填并解除单飞锁。
	useLayoutEffect(() => {
		return () => {
			jumpRevision.current++;
			jumpingRef.current = false;
		};
	}, [focusKey, shell?.appActive]);
	const jump = useCallback(
		async (entryId: string) => {
			if (!sessionId || preview || jumpingRef.current) return;
			jumpingRef.current = true;
			const revision = ++jumpRevision.current;
			setActionError("");
			try {
				const result = await apiJson<{ editorText?: string }>(sessionPath(sessionId, "/tree/navigate"), {
					method: "POST",
					body: { entryId },
				});
				invalidateCachedSessionDetail(sessionId);
				if (revision !== jumpRevision.current) return;
				if (result.editorText) {
					const key = draftKey(sessionId);
					const existingText = sessionStorage.getItem(key)?.trim() ?? "";
					const existingImages = sessionStorage.getItem(`${key}:images`)?.trim() ?? "";
					const hasImages = Boolean(existingImages && existingImages !== "[]");
					if (!existingText && !hasImages) {
						sessionStorage.setItem(key, result.editorText);
						sessionStorage.removeItem(`${key}:id`);
					}
				}
				navigate(`/s/${encodeURIComponent(sessionId)}`, { viewTransition: true });
			} catch (cause) {
				if (revision !== jumpRevision.current) return;
				setActionError(cause instanceof Error ? cause.message : "分支导航未完成");
				await refresh();
			} finally {
				if (revision === jumpRevision.current) jumpingRef.current = false;
			}
		},
		[sessionId, preview, navigate, refresh],
	);
	/** 三种选择：不总结在这里直接导航；总结与自定义提示词把目标条目交给聊天页，导航与总结必须同一次调用。 */
	const choose = useCallback(
		async (mode: "none" | "summarize" | "custom") => {
			if (!sessionId || !choice || jumpingRef.current) return;
			const entryId = choice;
			setChoice("");
			if (mode === "none") await jump(entryId);
			else navigate(branchSummaryHref(sessionId, entryId, mode), { viewTransition: true });
		},
		[sessionId, choice, jump, navigate],
	);
	useEffect(() => {
		if (choice) setChoiceIndex(0);
	}, [choice]);
	// 选择对话框打开时记录焦点并在关闭后归还；箭头键移动光标不重置焦点。
	const choiceIndexRef = useRef(choiceIndex);
	choiceIndexRef.current = choiceIndex;
	const chooseRef = useRef(choose);
	chooseRef.current = choose;
	useLayoutEffect(() => {
		if (!choice) return;
		const previous = document.activeElement;
		const list = listRef.current;
		choiceDialogRef.current?.querySelector<HTMLElement>(".summary-option")?.focus({ preventScroll: true });
		const onKey = (event: KeyboardEvent) => {
			const dialog = choiceDialogRef.current;
			if (
				!dialog ||
				dialog.closest("[inert]") ||
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229
			)
				return;
			if (event.key === "Escape") {
				event.preventDefault();
				setChoice("");
				return;
			}
			if (event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey) {
				const items = focusableElements(dialog);
				const active =
					document.activeElement instanceof HTMLElement && dialog.contains(document.activeElement)
						? document.activeElement
						: null;
				const target = resolveDialogTabTarget(items, active, event.shiftKey);
				if (target) {
					event.preventDefault();
					if (target === "dialog") dialog.focus();
					else target.focus();
				}
				return;
			}
			if (!isNavigationKeyEvent(event)) return;
			if (event.key === "ArrowUp" || event.key === "ArrowDown") {
				const options = [...dialog.querySelectorAll<HTMLButtonElement>(".summary-option")];
				if (options.length === 0) return;
				event.preventDefault();
				const active = document.activeElement;
				const focused = active instanceof HTMLButtonElement ? options.indexOf(active) : -1;
				const from = focused >= 0 ? focused : choiceIndexRef.current;
				const step = event.key === "ArrowUp" ? -1 : 1;
				const next = (from + step + options.length) % options.length;
				setChoiceIndex(next);
				options[next]?.focus({ preventScroll: true });
				return;
			}
			if (event.key === "Enter") {
				if (document.activeElement instanceof HTMLButtonElement && dialog.contains(document.activeElement)) {
					return;
				}
				event.preventDefault();
				const mode = (["none", "summarize", "custom"] as const)[choiceIndexRef.current];
				void chooseRef.current(mode);
			}
		};
		window.addEventListener("keydown", onKey, true);
		return () => {
			window.removeEventListener("keydown", onKey, true);
			if (document.querySelector("dialog[open], .standby-scrim, .palette-scrim")) return;
			if (
				previous instanceof HTMLElement &&
				previous !== document.body &&
				previous.isConnected &&
				!previous.closest("[inert]")
			) {
				previous.focus({ preventScroll: true });
			} else if (list?.isConnected && !list.closest("[inert]")) {
				list.focus({ preventScroll: true });
			}
		};
	}, [choice]);
	const effectiveTree = useMemo(
		() => (tree ? applyTreeLabelOverrides(tree, labelOverrides) : undefined),
		[tree, labelOverrides],
	);
	const toolCalls = useMemo(() => collectToolCalls(effectiveTree ?? []), [effectiveTree]);
	const allRows = useMemo(
		() => layoutTree(buildVisibleTree(effectiveTree ?? [], leafId, filter), leafId),
		[effectiveTree, leafId, filter],
	);
	// 行文案预计算：搜索过滤与渲染复用，避免每次输入都重算整棵树的文案。
	const rowTexts = useMemo(
		() => new Map(allRows.map((row) => [row.node.entry.id, rowText(row.node, toolCalls)])),
		[allRows, toolCalls],
	);
	const foldResult = useMemo(() => applyFold(allRows, folded), [allRows, folded]);
	const rows = useMemo(() => {
		if (!query.trim()) return foldResult.visible;
		return allRows.filter((row) => matchesSearch(row.node, rowTexts.get(row.node.entry.id)!, query));
	}, [allRows, foldResult, query, rowTexts]);
	const filterLeafId = useMemo(
		() => resolveVisibleLeafId(effectiveTree ?? [], allRows, leafId),
		[effectiveTree, allRows, leafId],
	);
	const activeLeafId = useMemo(() => {
		if (query.trim()) {
			return filterLeafId && rows.some((row) => row.node.entry.id === filterLeafId) ? filterLeafId : null;
		}
		return resolveVisibleLeafId(effectiveTree ?? [], rows, leafId);
	}, [effectiveTree, rows, leafId, filterLeafId, query]);
	const leafIndex = useMemo(
		() => (activeLeafId ? rows.findIndex((row) => row.node.entry.id === activeLeafId) : -1),
		[rows, activeLeafId],
	);
	const resolvedCursor = visibleTreeCursor(allRows, rows, cursorId ?? activeLeafId ?? leafId);
	const cursorIndex = resolvedCursor >= 0 ? resolvedCursor : leafIndex >= 0 ? leafIndex : rows.length - 1;
	const overlayBlocked = !!choice || !!editingLabel || filterOpen || !!shell?.appActive || !!shell?.overlay;
	const targetId = kbdActive && !overlayBlocked ? (rows[cursorIndex]?.node.entry.id ?? null) : null;
	usePointerMutex(targetId !== null, clearKeyboard);

	const openLabelEditor = useCallback((node: TreeNode) => {
		const initial = node.label ?? "";
		setLabelDraft(initial);
		setLabelError("");
		setLabelSaving(false);
		setEditingLabel({ entryId: node.entry.id, initial });
	}, []);

	const closeLabelEditor = useCallback(() => {
		if (labelSaving) return;
		setEditingLabel(null);
		setLabelError("");
	}, [labelSaving]);

	const saveLabel = useCallback(async () => {
		if (!editingLabel || labelSaving) return;
		const trimmed = labelDraft.trim();
		if (Array.from(trimmed).length > LABEL_MAX_LENGTH) {
			setLabelError(`节点标记不能超过 ${LABEL_MAX_LENGTH} 个字符`);
			return;
		}
		const nextLabel = trimmed.length > 0 ? trimmed : null;
		if (preview) {
			setLabelOverrides((current) => {
				const next = new Map(current);
				next.set(editingLabel.entryId, nextLabel);
				return next;
			});
			setEditingLabel(null);
			showToast(nextLabel ? "已更新节点标记" : "已清除节点标记");
			return;
		}
		if (!sessionId) return;
		setLabelSaving(true);
		setLabelError("");
		try {
			const res = await apiJson<{ ok: boolean; entryId: string; label: string | null }>(
				sessionPath(sessionId, "/tree/label"),
				{
					method: "POST",
					body: { entryId: editingLabel.entryId, label: nextLabel },
				},
			);
			const confirmed = res.label ?? null;
			setLabelOverrides((current) => {
				const next = new Map(current);
				next.set(editingLabel.entryId, confirmed);
				return next;
			});
			setEditingLabel(null);
			showToast(confirmed ? "已更新节点标记" : "已清除节点标记");
			void refresh();
		} catch (cause) {
			setLabelError(cause instanceof Error ? cause.message : "节点标记保存未完成，请重试");
		} finally {
			setLabelSaving(false);
		}
	}, [editingLabel, labelDraft, labelSaving, preview, sessionId, showToast, refresh]);

	const copyRowContent = useCallback(
		async (node: TreeNode) => {
			const content = entryCopyText(node, toolCalls);
			try {
				await navigator.clipboard.writeText(content);
				setCopiedRowId(node.entry.id);
				if (copyResetTimerRef.current !== null) window.clearTimeout(copyResetTimerRef.current);
				copyResetTimerRef.current = window.setTimeout(() => {
					copyResetTimerRef.current = null;
					setCopiedRowId(null);
				}, 1800);
				showToast("已复制节点内容");
			} catch {
				showToast("无法复制，请检查浏览器权限");
			}
		},
		[toolCalls, showToast],
	);

	// 编辑节点标记弹窗焦点管理与 Esc/Tab 拦截。
	const labelSavingRef = useRef(labelSaving);
	labelSavingRef.current = labelSaving;
	useLayoutEffect(() => {
		if (!editingLabel) return;
		const previous = document.activeElement;
		const list = listRef.current;
		const input = labelInputRef.current;
		if (input) {
			input.focus({ preventScroll: true });
			input.select();
		}
		const onKey = (event: KeyboardEvent) => {
			const dialog = labelDialogRef.current;
			if (
				!dialog ||
				dialog.closest("[inert]") ||
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229
			) {
				return;
			}
			if (event.key === "Escape") {
				event.preventDefault();
				if (!labelSavingRef.current) setEditingLabel(null);
				return;
			}
			if (event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey) {
				const items = focusableElements(dialog);
				const active =
					document.activeElement instanceof HTMLElement && dialog.contains(document.activeElement)
						? document.activeElement
						: null;
				const target = resolveDialogTabTarget(items, active, event.shiftKey);
				if (target) {
					event.preventDefault();
					if (target === "dialog") dialog.focus();
					else target.focus();
				}
			}
		};
		window.addEventListener("keydown", onKey, true);
		return () => {
			window.removeEventListener("keydown", onKey, true);
			if (document.querySelector("dialog[open], .standby-scrim, .palette-scrim")) return;
			if (
				previous instanceof HTMLElement &&
				previous !== document.body &&
				previous.isConnected &&
				!previous.closest("[inert]")
			) {
				previous.focus({ preventScroll: true });
			} else if (list?.isConnected && !list.closest("[inert]")) {
				list.focus({ preventScroll: true });
			}
		};
	}, [editingLabel]);
	const [narrowViewport, setNarrowViewport] = useState(
		() =>
			typeof window !== "undefined" &&
			typeof window.matchMedia === "function" &&
			window.matchMedia("(max-width: 960px)").matches,
	);
	useEffect(() => {
		if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
		const mq = window.matchMedia("(max-width: 960px)");
		const sync = () => setNarrowViewport(mq.matches);
		sync();
		mq.addEventListener("change", sync);
		return () => mq.removeEventListener("change", sync);
	}, []);

	const moveTo = useCallback((row: TreeRow) => {
		listRef.current?.focus({ preventScroll: true });
		setCursorId(row.node.entry.id);
		setKbdActive(true);
	}, []);

	// Esc 返回会话；方向键、Home/End 与 Enter 收敛在树列表内部，避免拦截按钮、弹层或待机层。
	useEffect(() => {
		if (preview || overlayBlocked) return;
		const onKey = (event: KeyboardEvent) => {
			if (
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229 ||
				document.querySelector(
					'.palette-scrim, .standby-scrim, .summary-scrim, dialog[open], .session-menu, .popover:not([data-exiting="true"]), .select__popover:not([data-exiting="true"]), [data-slot="popover-dialog"]',
				)
			) {
				return;
			}
			const target = event.target;
			const list = listRef.current;
			if (!(target instanceof HTMLElement) || !list) return;
			if (target.isContentEditable || target.matches("input, textarea, select")) return;
			if (event.key === "Escape") {
				event.preventDefault();
				navigate(`/s/${sessionId}`, { viewTransition: true });
				return;
			}
			const row = rows[cursorIndex];
			const fromList =
				target === document.body || target === list || (list.contains(target) && target.matches(".tree-row"));
			if (!fromList || !row || !isNavigationKeyEvent(event)) return;
			const id = row.node.entry.id;
			switch (event.key) {
				case "ArrowUp":
				case "ArrowDown": {
					if (!kbdActive) {
						const initial = cursorId === null && leafIndex < 0 ? 0 : cursorIndex;
						moveTo(rows[Math.max(0, Math.min(rows.length - 1, initial))]);
						break;
					}
					const step = event.key === "ArrowUp" ? -1 : 1;
					moveTo(rows[Math.max(0, Math.min(rows.length - 1, cursorIndex + step))]);
					break;
				}
				case "Home":
					moveTo(rows[0]);
					break;
				case "End":
					moveTo(rows[rows.length - 1]);
					break;
				case "ArrowLeft": {
					if (query.trim()) return;
					if (foldable(row) && !folded.has(id)) {
						moveTo(row);
						setFolded((current) => new Set(current).add(id));
					} else {
						const parent = allRows[row.parentIndex];
						const index = visibleTreeCursor(allRows, rows, parent?.node.entry.id ?? null);
						moveTo(rows[index] ?? row);
					}
					break;
				}
				case "ArrowRight": {
					if (query.trim()) return;
					if (folded.has(id) && foldable(row)) {
						moveTo(row);
						setFolded((current) => {
							const next = new Set(current);
							next.delete(id);
							return next;
						});
					} else {
						const child = rows[cursorIndex + 1];
						moveTo(child?.parentIndex === row.index ? child : row);
					}
					break;
				}
				case "Enter":
					if (event.repeat) return;
					moveTo(row);
					selectRow(id);
					break;
				default:
					return;
			}
			event.preventDefault();
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, [
		preview,
		overlayBlocked,
		rows,
		allRows,
		folded,
		query,
		leafIndex,
		cursorId,
		cursorIndex,
		kbdActive,
		moveTo,
		selectRow,
		navigate,
		sessionId,
	]);

	useLayoutEffect(() => {
		const list = listRef.current;
		if (!list) return;
		if (cursorIndex >= 0 && targetId) {
			const row = rowRefs.current.get(targetId);
			if (row) scrollRowIntoView(list, row);
			initialLeafScrolled.current = true;
		} else if (!initialLeafScrolled.current && activeLeafId && leafIndex >= 0) {
			const leaf = rowRefs.current.get(activeLeafId);
			if (leaf) {
				scrollRowIntoView(list, leaf);
				initialLeafScrolled.current = true;
			}
		}
	}, [targetId, cursorIndex, activeLeafId, leafIndex]);

	function toggleFold(row: TreeRow) {
		const id = row.node.entry.id;
		setFolded((current) => {
			const next = new Set(current);
			if (next.has(id)) next.delete(id);
			else next.add(id);
			return next;
		});
	}
	const foldableRows = useMemo(() => allRows.filter(foldable), [allRows]);

	return (
		<main className="chat-main tree-main">
			<header className="chat-header">
				<SidebarHeaderToggle />
				<HardDrive size={16} aria-hidden="true" />
				<h1>
					{title}
					<span className="tree-suffix">· 分支树</span>
				</h1>
				{preview && <span className="preview-tag">设计预览 · 示例数据</span>}
				<button
					type="button"
					className="btn-icon sm-28 tree-close"
					aria-label="关闭分支树，返回会话"
					onClick={() => navigate(`/s/${sessionId}${preview ? "?preview=1" : ""}`, { viewTransition: true })}
				>
					<X size={16} aria-hidden="true" />
				</button>
			</header>
			{(error || actionError) && (
				<Notification
					className="tree-toast"
					label="分支树提示"
					kind="danger"
					duration={actionError && !error ? 3200 : 0}
					onDismiss={actionError && !error ? () => setActionError("") : undefined}
				>
					<CircleAlert size={16} aria-hidden="true" />
					<span className="notification-message">{actionError || error}</span>
					{error && (
						<button
							type="button"
							className="btn-ghost notice-action"
							onClick={() => {
								setActionError("");
								void refresh();
							}}
						>
							重试
						</button>
					)}
				</Notification>
			)}
			<div className="tree-toolbar">
				<div className="tree-search">
					<Search size={16} aria-hidden="true" />
					<input
						aria-label="搜索条目"
						placeholder="搜索条目"
						value={query}
						onChange={(event) => setQuery(event.target.value)}
						onKeyDown={(event) => {
							if (event.nativeEvent.isComposing || event.keyCode === 229) return;
							if (event.key === "Escape" && query) {
								event.preventDefault();
								event.stopPropagation();
								setQuery("");
								return;
							}
							if (preview || !isNavigationKeyEvent(event.nativeEvent)) return;
							if ((event.key === "ArrowDown" || event.key === "Enter") && rows[0]) {
								event.preventDefault();
								event.stopPropagation();
								moveTo(rows[0]);
							}
						}}
					/>
				</div>
				<Select
					aria-label="视图过滤"
					className="tree-filter"
					selectedKey={filter}
					isOpen={filterOpen}
					onOpenChange={setFilterOpen}
					onSelectionChange={(key) => {
						setFilter(key as ViewFilter);
						saveViewFilter(key as ViewFilter);
						setFolded(new Set());
					}}
				>
					<Label className="visually-hidden">视图过滤</Label>
					<Select.Trigger ref={filterTriggerRef} className="tree-filter-trigger">
						<span>{VIEW_FILTERS.find((item) => item.id === filter)?.label}</span>
						<ChevronDown size={14} aria-hidden="true" />
					</Select.Trigger>
					<Select.Popover
						className="tier-2-glass tier-2-menu tree-filter-popover"
						placement="bottom start"
						offset={6}
					>
						<ListBox className="tier-2-menu-list">
							{VIEW_FILTERS.map((item) => (
								<ListBox.Item
									key={item.id}
									id={item.id}
									textValue={item.label}
									className="menu-row tree-filter-option"
								>
									<span>{item.label}</span>
									{filter === item.id && <Check size={14} className="tree-filter-check" aria-hidden="true" />}
								</ListBox.Item>
							))}
						</ListBox>
					</Select.Popover>
				</Select>
				<span className="tree-toolbar-spacer" />
				<ActionTooltip label="全部展开">
					<button
						type="button"
						className="btn-ghost tree-toolbar-button"
						aria-label="全部展开"
						onClick={() => setFolded(new Set())}
					>
						<ChevronsUpDown size={16} aria-hidden="true" />
						全部展开
					</button>
				</ActionTooltip>
				<ActionTooltip label="全部折叠">
					<button
						type="button"
						className="btn-ghost tree-toolbar-button"
						aria-label="全部折叠"
						onClick={() => setFolded(new Set(foldableRows.map((row) => row.node.entry.id)))}
					>
						<ChevronsDownUp size={16} aria-hidden="true" />
						全部折叠
					</button>
				</ActionTooltip>
				<span className="tree-counter">
					{leafIndex >= 0 ? leafIndex + 1 : "–"} / {rows.length} 条
				</span>
			</div>
			<ul
				className="tree-list kbd-focus-scope"
				ref={listRef}
				tabIndex={-1}
				aria-label="分支树条目"
				data-kbd-active={targetId !== null || undefined}
				onBlur={(event) => {
					if (!event.currentTarget.contains(event.relatedTarget) && !overlayBlocked) clearKeyboard();
				}}
			>
				{tree === undefined ? (
					<li className="tree-empty">{error ? "分支树加载失败，请点击上方「重试」" : "正在读取分支树…"}</li>
				) : rows.length === 0 ? (
					<li className="tree-empty">{query ? "没有匹配的条目" : "此会话还没有条目"}</li>
				) : (
					rows.map((row, index) => {
						const id = row.node.entry.id;
						const text = rowTexts.get(id)!;
						const summary = row.node.entry.type === "branch_summary";
						const isFolded = folded.has(id) && foldable(row);
						const isCurrentLeaf = id === activeLeafId;
						const isCopied = copiedRowId === id;
						return (
							<li
								key={id}
								ref={(el) => {
									if (el) rowRefs.current.set(id, el);
									else rowRefs.current.delete(id);
								}}
								tabIndex={index === cursorIndex ? 0 : -1}
								className={`tree-row tree-row-${text.kind} ${isCurrentLeaf ? "tree-row-current" : ""}`}
								onFocus={(event) => {
									if (event.target !== event.currentTarget) {
										clearKeyboard();
										return;
									}
									setCursorId(id);
									setKbdActive(event.currentTarget.matches(":focus-visible"));
								}}
								onClick={() => {
									clearKeyboard();
									setCursorId(id);
									selectRow(id);
								}}
								onKeyDown={(event) => {
									if (
										event.target !== event.currentTarget ||
										event.key !== "Enter" ||
										event.repeat ||
										!isNavigationKeyEvent(event.nativeEvent) ||
										preview ||
										overlayBlocked
									)
										return;
									event.preventDefault();
									selectRow(id);
								}}
							>
								<RowPrefix row={row} />
								{row.showConnector && row.childCount > 0 && (
									<span className="tree-branch-offset" aria-hidden="true" />
								)}
								<RowIcon kind={text.kind} summary={summary} />
								{text.role && <span className="tree-role">{text.role}</span>}
								<span
									className={`tree-text ${text.kind !== "user" && text.kind !== "assistant" ? "tree-text-muted" : ""}`}
								>
									{text.text}
								</span>
								{row.node.label && (
									<span className="tree-label-badge" title={row.node.label}>
										{row.node.label}
									</span>
								)}
								{foldable(row) && (
									<button
										type="button"
										className="tree-fold"
										aria-expanded={!isFolded}
										aria-label={isFolded ? "展开分支" : "折叠分支"}
										onClick={(event) => {
											event.stopPropagation();
											toggleFold(row);
										}}
									>
										<ChevronRight
											size={14}
											className="tree-fold-chevron"
											data-expanded={!isFolded ? "true" : "false"}
											aria-hidden="true"
										/>
										{isFolded && (
											<span className="tree-fold-count">
												已隐藏 {foldResult.hiddenCounts.get(id) ?? 0} 条
											</span>
										)}
									</button>
								)}
								<span className="tree-row-actions">
									<ActionTooltip label="编辑节点标记">
										<button
											type="button"
											className="btn-icon xs-24 tree-row-action"
											aria-label="编辑节点标记"
											onClick={(event) => {
												event.stopPropagation();
												openLabelEditor(row.node);
											}}
										>
											<Tag size={14} aria-hidden="true" />
										</button>
									</ActionTooltip>
									<ActionTooltip label={isCopied ? "已复制" : "复制"}>
										<button
											type="button"
											className="btn-icon xs-24 tree-row-action"
											data-copied={isCopied || undefined}
											aria-label={isCopied ? "已复制" : "复制节点内容"}
											onClick={(event) => {
												event.stopPropagation();
												void copyRowContent(row.node);
											}}
										>
											<IconSwap
												active={isCopied}
												size={14}
												idle={<Copy size={14} aria-hidden="true" />}
												swapped={<Check size={14} aria-hidden="true" />}
											/>
										</button>
									</ActionTooltip>
								</span>
								{isCurrentLeaf && <span className="tree-current">当前位置</span>}
							</li>
						);
					})
				)}
				<KbdFocusOverlay
					containerRef={listRef}
					itemRefs={rowRefs}
					targetId={targetId}
					as="li"
					style={kbdStyle}
					insetX={narrowViewport ? 12 : 20}
					insetY={1}
				/>
			</ul>
			{choicePresence.mounted && (
				<div
					ref={choicePresence.surfaceRef}
					className="summary-layer"
					data-state={choicePresence.state}
					data-exiting={choicePresence.exiting ? "true" : undefined}
					inert={choicePresence.exiting || undefined}
					aria-hidden={choicePresence.exiting || undefined}
				>
					<div
						className={
							choicePresence.exiting
								? "summary-backdrop tier-3-scrim"
								: "summary-scrim summary-backdrop tier-3-scrim"
						}
						role="none"
						onMouseDown={choicePresence.exiting ? undefined : () => setChoice("")}
					/>
					<div
						ref={choiceDialogRef}
						tabIndex={choicePresence.exiting ? undefined : -1}
						className="summary-dialog tier-3-dialog"
						role="dialog"
						aria-modal="true"
						aria-label="切换分支节点"
						onMouseDown={(event) => event.stopPropagation()}
					>
						<div className="summary-dialog-head">
							<h2>切换分支节点</h2>
							<button
								type="button"
								className="btn-icon sm-28"
								aria-label="关闭"
								onClick={() => {
									if (!choicePresence.exiting) setChoice("");
								}}
							>
								<X size={16} aria-hidden="true" />
							</button>
						</div>
						<div className="summary-dialog-options">
							{[
								{ mode: "none" as const, icon: CornerUpLeft, label: "直接回退" },
								{ mode: "summarize" as const, icon: Sparkles, label: "总结后回退" },
								{ mode: "custom" as const, icon: PencilLine, label: "自定义提示词总结" },
							].map((option, index) => (
								<button
									type="button"
									key={option.mode}
									className={`menu-row summary-option cjk ${index === choiceIndex ? "summary-option-active" : ""}`}
									onFocus={() => {
										if (!choicePresence.exiting) setChoiceIndex(index);
									}}
									onMouseEnter={() => {
										if (!choicePresence.exiting) setChoiceIndex(index);
									}}
									onClick={() => {
										if (!choicePresence.exiting) void choose(option.mode);
									}}
								>
									<option.icon size={16} aria-hidden="true" />
									<span>{option.label}</span>
								</button>
							))}
						</div>
					</div>
				</div>
			)}
			{labelPresence.mounted && (
				<div
					ref={labelPresence.surfaceRef}
					className="summary-layer"
					data-state={labelPresence.state}
					data-exiting={labelPresence.exiting ? "true" : undefined}
					inert={labelPresence.exiting || undefined}
					aria-hidden={labelPresence.exiting || undefined}
				>
					<div
						className={
							labelPresence.exiting
								? "summary-backdrop tier-3-scrim"
								: "summary-scrim summary-backdrop tier-3-scrim"
						}
						role="none"
						onMouseDown={labelPresence.exiting ? undefined : closeLabelEditor}
					/>
					<div
						ref={labelDialogRef}
						tabIndex={labelPresence.exiting ? undefined : -1}
						className="summary-dialog tree-label-dialog tier-3-dialog"
						role="dialog"
						aria-modal="true"
						aria-labelledby="tree-label-title"
						onMouseDown={(event) => event.stopPropagation()}
					>
						<form
							className="tree-label-form"
							onSubmit={(event) => {
								event.preventDefault();
								if (!labelPresence.exiting) void saveLabel();
							}}
						>
							<h2 id="tree-label-title" className="tree-label-title">
								编辑节点标记
							</h2>
							<input
								ref={labelInputRef}
								type="text"
								className="tree-label-input"
								aria-label="节点标记"
								placeholder="输入节点标记，留空可清除"
								maxLength={LABEL_MAX_LENGTH}
								value={labelDraft}
								disabled={labelSaving}
								onChange={(event) => {
									setLabelDraft(event.target.value);
									if (labelError) setLabelError("");
								}}
								onKeyDown={(event) => {
									if (event.nativeEvent.isComposing || event.keyCode === 229) return;
									if (event.key === "Escape") {
										event.preventDefault();
										closeLabelEditor();
									}
								}}
							/>
							{labelError && (
								<p className="tree-label-error" role="alert">
									{labelError}
								</p>
							)}
							<div className="tree-label-actions">
								<button
									type="button"
									className="tier-1-btn-outline cjk"
									disabled={labelSaving}
									onClick={closeLabelEditor}
								>
									取消
								</button>
								<button type="submit" className="tier-1-btn-primary cjk" disabled={labelSaving}>
									{labelSaving ? "保存中…" : "保存"}
								</button>
							</div>
						</form>
					</div>
				</div>
			)}
			{toast && (
				<Notification
					key={toastKey}
					className="tree-toast"
					label="消息提示"
					duration={2600}
					lifetimeKey={toastKey}
					onDismiss={() => setToast("")}
				>
					<Info size={16} aria-hidden="true" />
					<span className="notification-message">{toast}</span>
				</Notification>
			)}
		</main>
	);
}
