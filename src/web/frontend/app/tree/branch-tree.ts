// 分支树的纯逻辑：可见性过滤、排序、层级与连接符/竖线的推导、折叠、行文案。
// 对齐 pi TUI 的 TreeList（dist/modes/interactive/components/tree-selector.js）：
//   flattenTree / recalculateVisualStructure 决定 indent、showConnector、gutters；
//   isFoldable 决定可折叠行。规则说明见 doc/web/SPEC.md 与 doc/web/ARCHITECTURE.md。

type TreeMessage = {
	role: string;
	content?: unknown;
	stopReason?: string;
	steered?: boolean;
	errorMessage?: string;
	toolCallId?: string;
	toolName?: string;
	command?: string;
};
export type TreeEntry = {
	id: string;
	parentId: string | null;
	type: string;
	timestamp: string;
	message?: TreeMessage;
	summary?: string;
	tokensBefore?: number;
	customType?: string;
	display?: boolean;
	content?: unknown;
	name?: string;
	label?: string;
	modelId?: string;
	thinkingLevel?: string;
};
export type TreeNode = {
	entry: TreeEntry;
	children: TreeNode[];
	label?: string;
	labelTimestamp?: string;
	/** 原始树中通往当前叶的路径；过滤后仍保留排序依据。 */
	activePath?: boolean;
	/** 过滤前的深度优先序号，防止隐藏祖先后重排其后代。 */
	traversalOrder?: number;
};

const SETTINGS_TYPES = new Set(["label", "custom", "model_change", "thinking_level_change", "session_info"]);

function isSettingsEntry(entry: TreeEntry): boolean {
	return SETTINGS_TYPES.has(entry.type) || (entry.type === "custom_message" && entry.display === false);
}

/** 视图过滤档位，与 TUI 的 filterMode 一一对应（ctrl+o 循环切换）。 */
export type ViewFilter = "default" | "no-tools" | "user-only" | "labeled-only" | "all";

export const VIEW_FILTERS: { id: ViewFilter; label: string }[] = [
	{ id: "default", label: "默认视图" },
	{ id: "no-tools", label: "无工具" },
	{ id: "user-only", label: "仅用户" },
	{ id: "labeled-only", label: "仅标记" },
	{ id: "all", label: "全部" },
];

const FILTER_STORAGE_KEY = "cst-tree-view";

export function loadViewFilter(): ViewFilter {
	try {
		const saved = localStorage.getItem(FILTER_STORAGE_KEY);
		if (saved && VIEW_FILTERS.some((item) => item.id === saved)) return saved as ViewFilter;
	} catch {
		/* 隐私模式下 localStorage 不可用时用默认档 */
	}
	return "default";
}

export function saveViewFilter(filter: ViewFilter) {
	try {
		localStorage.setItem(FILTER_STORAGE_KEY, filter);
	} catch {
		/* 同 loadViewFilter */
	}
}

function textContent(content: unknown): string {
	if (typeof content === "string") return content;
	if (!Array.isArray(content)) return "";
	let result = "";
	for (const block of content) {
		if (typeof block === "object" && block !== null && (block as { type?: unknown }).type === "text") {
			result += (block as { text?: string }).text ?? "";
		}
	}
	return result;
}

/** 各档通用的可见性：隐藏无正文 assistant（错误、中止与当前叶除外）。设置类条目的隐藏是默认档的过滤，见 visibleByFilter。 */
export function visibleByDefault(entry: TreeEntry, leafId: string | null): boolean {
	if (entry.type === "message" && entry.message?.role === "assistant" && entry.id !== leafId) {
		const hasText = textContent(entry.message.content).trim().length > 0;
		const stop = entry.message.stopReason;
		const errorOrAborted = Boolean(entry.message.steered) || (!!stop && stop !== "stop" && stop !== "toolUse");
		if (!hasText && !errorOrAborted) return false;
	}
	return true;
}

/** 过滤档位内的可见性。无正文 assistant 的隐藏各档通用，先于档位过滤（与 TUI applyFilter 一致）。 */
export function visibleByFilter(node: TreeNode, filter: ViewFilter): boolean {
	const entry = node.entry;
	switch (filter) {
		case "user-only":
			return entry.type === "message" && entry.message?.role === "user";
		case "no-tools":
			return !isSettingsEntry(entry) && !(entry.type === "message" && entry.message?.role === "toolResult");
		case "labeled-only":
			return node.label !== undefined;
		case "all":
			return true;
		default:
			return !isSettingsEntry(entry);
	}
}

// 长会话可形成数千层单链。先序遍历的逆序保证每个孩子先于父节点处理。
function preorder(roots: TreeNode[], compare?: (a: TreeNode, b: TreeNode) => number): TreeNode[] {
	const result: TreeNode[] = [];
	const stack: TreeNode[] = [];
	const push = (nodes: TreeNode[]) => {
		const ordered = compare && nodes.length > 1 ? [...nodes].sort(compare) : nodes;
		for (let i = ordered.length - 1; i >= 0; i--) stack.push(ordered[i]);
	};
	push(roots);
	while (stack.length) {
		const node = stack.pop()!;
		result.push(node);
		push(node.children);
	}
	return result;
}

function activePath(nodes: TreeNode[], leafId: string | null, includeMarked = false): Set<TreeNode> {
	const active = new Set<TreeNode>();
	for (let i = nodes.length - 1; i >= 0; i--) {
		const node = nodes[i];
		if (
			node.entry.id === leafId ||
			(includeMarked && node.activePath) ||
			node.children.some((child) => active.has(child))
		) {
			active.add(node);
		}
	}
	return active;
}

/** 节点标记最大字符数，与服务端契约保持一致。 */
export const LABEL_MAX_LENGTH = 120;

/** 过滤不可见条目；被隐藏条目的子条目挂到最近的可见祖先（TUI 的 findVisibleAncestor）。 */
export function buildVisibleTree(roots: TreeNode[], leafId: string | null, filter: ViewFilter = "default"): TreeNode[] {
	const nodes = preorder(roots);
	const active = activePath(nodes, leafId);
	const ranked = preorder(roots, (a, b) => Number(active.has(b)) - Number(active.has(a)) || byTimestamp(a, b));
	const ranks = new Map(ranked.map((node, rank) => [node, rank]));
	const visible: TreeNode[] = [];
	const parents = new Map<TreeNode, TreeNode[]>();
	for (const node of nodes) {
		let target = parents.get(node) ?? visible;
		if (visibleByDefault(node.entry, leafId) && visibleByFilter(node, filter)) {
			const children: TreeNode[] = [];
			target.push({ ...node, activePath: active.has(node), traversalOrder: ranks.get(node), children });
			target = children;
		}
		for (const child of node.children) parents.set(child, target);
	}
	return visible;
}

/** 一行的绘制参数，字段与 TUI 的 FlatNode 对应。 */
export type TreeRow = {
	node: TreeNode;
	/** TUI 的 indent：内容缩进级数，单子链条持平。 */
	indent: number;
	/** 实际显示的缩进；多根时整体左移一级。 */
	displayIndent: number;
	/** 该行画连接符。 */
	showConnector: boolean;
	/** 连接符所在列，等于 displayIndent - 1。 */
	connectorColumn: number;
	/** 需要延续的竖线；show 为假表示该列留空（末位兄弟的子树）。 */
	gutters: { column: number; show: boolean }[];
	isLast: boolean;
	/** 可见子条目数。 */
	childCount: number;
	/** 父行的可见子条目数；根为 0。 */
	parentChildCount: number;
	index: number;
	parentIndex: number;
	subtreeEnd: number;
};

/** Keep the cursor on the same entry, or on its closest visible ancestor after folding. */
export function visibleTreeCursor(
	allRows: readonly TreeRow[],
	rows: readonly TreeRow[],
	entryId: string | null,
): number {
	if (entryId === null) return -1;
	let row = allRows.find((candidate) => candidate.node.entry.id === entryId);
	while (row) {
		const id = row.node.entry.id;
		const index = rows.findIndex((candidate) => candidate.node.entry.id === id);
		if (index >= 0) return index;
		row = allRows[row.parentIndex];
	}
	return -1;
}

/**
 * 将当前叶节点映射到可见行集合：若 `leafId` 指向被默认过滤或折叠隐藏的节点（如模型切换/设置记录），
 * 沿原始树父链回溯到最近的可见祖先，用于高亮「当前位置」与计算 `x / N 条`。
 */
export function resolveVisibleLeafId(
	rawRoots: readonly TreeNode[],
	visibleRows: readonly TreeRow[],
	leafId: string | null,
): string | null {
	if (!leafId || visibleRows.length === 0) return null;
	const visibleIds = new Set(visibleRows.map((row) => row.node.entry.id));
	if (visibleIds.has(leafId)) return leafId;

	const parentById = new Map<string, string | null>();
	const stack: { node: TreeNode; parentId: string | null }[] = [];
	for (let i = rawRoots.length - 1; i >= 0; i--) {
		stack.push({ node: rawRoots[i]!, parentId: null });
	}
	while (stack.length > 0) {
		const { node, parentId } = stack.pop()!;
		const id = node.entry.id;
		parentById.set(id, parentId ?? node.entry.parentId ?? null);
		for (let i = node.children.length - 1; i >= 0; i--) {
			stack.push({ node: node.children[i]!, parentId: id });
		}
	}

	const visited = new Set<string>([leafId]);
	let current = parentById.get(leafId) ?? null;
	while (current !== null) {
		if (visibleIds.has(current)) return current;
		if (visited.has(current)) break;
		visited.add(current);
		current = parentById.get(current) ?? null;
	}
	return null;
}

/** 递归应用本地已保存的节点标记覆盖（不修改原始树对象），保持过滤与搜索一致。 */
export function applyTreeLabelOverrides(
	roots: readonly TreeNode[],
	overrides: ReadonlyMap<string, string | null>,
): TreeNode[] {
	if (overrides.size === 0) return roots as TreeNode[];
	const clone = (list: readonly TreeNode[]): TreeNode[] =>
		list.map((node) => {
			const children = node.children.length ? clone(node.children) : [];
			if (!overrides.has(node.entry.id)) {
				return children === node.children ? node : { ...node, children };
			}
			const nextLabel = overrides.get(node.entry.id);
			return { ...node, label: nextLabel ?? undefined, children };
		});
	return clone(roots);
}

const byTimestamp = (a: TreeNode, b: TreeNode) =>
	new Date(a.entry.timestamp).getTime() - new Date(b.entry.timestamp).getTime();

/**
 * 铺平可见树。排序：含当前叶的子树排最前，其余按时间戳。
 * 缩进：分支点的子条目 +1；段首的第一代再 +1；单子链条持平。
 */
export function layoutTree(roots: TreeNode[], leafId: string | null): TreeRow[] {
	const rows: TreeRow[] = [];
	if (roots.length === 0) return rows;
	const containsLeaf = activePath(preorder(roots), leafId, true);
	const order = (nodes: TreeNode[]) =>
		[...nodes].sort((a, b) => {
			if (a.traversalOrder !== undefined && b.traversalOrder !== undefined)
				return a.traversalOrder - b.traversalOrder;
			return Number(containsLeaf.has(b)) - Number(containsLeaf.has(a)) || byTimestamp(a, b);
		});

	type StackItem = {
		node: TreeNode;
		indent: number;
		justBranched: boolean;
		showConnector: boolean;
		isLast: boolean;
		gutters: { column: number; show: boolean }[];
		isVirtualRootChild: boolean;
		parentIndex: number;
		parentChildCount: number;
	};
	const multipleRoots = roots.length > 1;
	const orderedRoots = order(roots);
	const stack: StackItem[] = [];
	for (let i = orderedRoots.length - 1; i >= 0; i--) {
		stack.push({
			node: orderedRoots[i],
			indent: multipleRoots ? 1 : 0,
			justBranched: multipleRoots,
			showConnector: multipleRoots,
			isLast: i === orderedRoots.length - 1,
			gutters: [],
			isVirtualRootChild: multipleRoots,
			parentIndex: -1,
			parentChildCount: 0,
		});
	}
	while (stack.length > 0) {
		const item = stack.pop() as StackItem;
		const index = rows.length;
		const displayIndent = multipleRoots ? Math.max(0, item.indent - 1) : item.indent;
		const connectorDisplayed = item.showConnector && !item.isVirtualRootChild;
		const connectorColumn = Math.max(0, displayIndent - 1);
		const children = order(item.node.children);
		rows.push({
			node: item.node,
			indent: item.indent,
			displayIndent,
			showConnector: connectorDisplayed,
			connectorColumn,
			gutters: item.gutters,
			isLast: item.isLast,
			childCount: children.length,
			parentChildCount: item.parentChildCount,
			index,
			parentIndex: item.parentIndex,
			subtreeEnd: index,
		});
		const multipleChildren = children.length > 1;
		const childIndent = multipleChildren || (item.justBranched && item.indent > 0) ? item.indent + 1 : item.indent;
		const childGutters = connectorDisplayed
			? [...item.gutters, { column: connectorColumn, show: !item.isLast }]
			: item.gutters;
		for (let i = children.length - 1; i >= 0; i--) {
			stack.push({
				node: children[i],
				indent: childIndent,
				justBranched: multipleChildren,
				showConnector: multipleChildren,
				isLast: i === children.length - 1,
				gutters: childGutters,
				isVirtualRootChild: false,
				parentIndex: index,
				parentChildCount: children.length,
			});
		}
	}
	// 子树按先序连续排列，逆序将最远行号传给父行。
	for (let i = rows.length - 1; i >= 0; i--) {
		const row = rows[i];
		const parent = rows[row.parentIndex];
		if (parent) parent.subtreeEnd = Math.max(parent.subtreeEnd, row.subtreeEnd);
	}
	return rows;
}

/** 行在某一列的绘制形态。 */
export type SlotMark = { kind: "empty" } | { kind: "square" } | { kind: "line" } | { kind: "line-hidden" };

/** 列 c 的形态：连接符列画方块；祖先段首传下来的竖线画线或留空。 */
export function slotMark(row: TreeRow, column: number): SlotMark {
	if (row.showConnector && column === row.connectorColumn) return { kind: "square" };
	const gutter = row.gutters.find((item) => item.column === column);
	if (gutter) return gutter.show ? { kind: "line" } : { kind: "line-hidden" };
	return { kind: "empty" };
}

/** 可折叠：有可见子条目，且（无可见父条目 或 可见父条目有多个可见子条目）。与 TUI isFoldable 一致。 */
export function foldable(row: TreeRow): boolean {
	return row.childCount > 0 && (row.parentIndex < 0 || row.parentChildCount > 1);
}

/** 应用折叠集合：被折叠行隐藏全部可见后代。返回剩余行与被折叠行的隐藏计数。 */
export function applyFold(
	rows: TreeRow[],
	folded: ReadonlySet<string>,
): { visible: TreeRow[]; hiddenCounts: Map<string, number> } {
	const hiddenCounts = new Map<string, number>();
	const ranges: (readonly [number, number])[] = [];
	for (const row of rows) {
		if (folded.has(row.node.entry.id) && foldable(row)) {
			hiddenCounts.set(row.node.entry.id, row.subtreeEnd - row.index);
			ranges.push([row.index, row.subtreeEnd] as const);
		}
	}
	if (!ranges.length) return { visible: rows, hiddenCounts };
	return {
		visible: rows.filter((row) => !ranges.some(([start, end]) => row.index > start && row.index <= end)),
		hiddenCounts,
	};
}

/** 剥离原始 Markdown 语法，输出供分支树单行摘要展示的干净纯文本。 */
export function stripMarkdownSummary(raw: string): string {
	const lines = raw.replace(/\r\n?/g, "\n").split("\n");
	const cleanedLines: string[] = [];
	for (const rawLine of lines) {
		// 跳过代码围栏行、水平分隔线与表格对齐分隔行
		if (/^\s*(?:`{3,}|~{3,})/.test(rawLine)) continue;
		if (/^\s{0,3}(?:[-*_]\s*){3,}$/.test(rawLine)) continue;
		if (/^\s*\|?(?:\s*:?-{3,}:?\s*\|)+\s*:?-{3,}:?\s*\|?\s*$/.test(rawLine)) continue;
		let line = rawLine
			.replace(/^\s{0,3}(?:>\s*)+/, "")
			.replace(/^\s{0,3}#{1,6}\s+/, "")
			.replace(/\s+#+\s*$/, "")
			.replace(/^\s*[-*+]\s+(?:\[[ xX]\]\s+)?/, "");
		if (line.includes("|")) {
			line = line
				.replace(/^\s*\|/, "")
				.replace(/\|\s*$/, "")
				.replace(/\s*\|\s*/g, " ");
		}
		cleanedLines.push(line);
	}
	let text = cleanedLines.join(" ");
	// 图片与链接保留可读文本，保留非链接的普通方括号（如 [可直接修]）
	text = text
		.replace(/!\[([^\]]*)\]\((?:[^()\s]+|\([^)]*\))*(?:\s+"[^"]*")?\)/g, "$1")
		.replace(/\[([^\]]+)\]\((?:[^()\s]+|\([^)]*\))+(?:\s+"[^"]*")?\)/g, "$1")
		.replace(/\[([^\]]+)\]\[[^\]]*\]/g, "$1")
		.replace(/<(https?:\/\/[^>\s]+)>/g, "$1");
	// 行内反引号代码与强调标记（保留 snake_case 标识符内部下划线）
	text = text
		.replace(/`+([^`]+)`+/g, "$1")
		.replace(/\*\*\*([^*\n]+)\*\*\*/g, "$1")
		.replace(/\*\*([^*\n]+)\*\*/g, "$1")
		.replace(/(?<![\w])___([^_\n]+)___(?![\w])/g, "$1")
		.replace(/(?<![\w])__([^_\n]+)__(?![\w])/g, "$1")
		.replace(/(?<!\*)\*([^\s*](?:[^*\n]*?[^\s*])?)\*(?!\*)/g, "$1")
		.replace(/(?<![\w])_([^\s_\n](?:[^_\n]*?[^\s_\n])?)_(?![\w])/g, "$1")
		.replace(/~~([^~\n]+)~~/g, "$1")
		.replace(/\\([\\`*_{}[\]()#+\-.!|>~])/g, "$1");
	return text.replace(/\s+/g, " ").trim();
}

const shorten = (text: string, max = 200) => stripMarkdownSummary(text).slice(0, max);

/** 提取分支树条目供「复制」按钮使用的完整原文。 */
export function entryCopyText(
	node: TreeNode,
	toolCalls: Map<string, { name: string; arguments: Record<string, unknown> }>,
): string {
	const entry = node.entry;
	if (entry.type === "message" && entry.message) {
		const raw = textContent(entry.message.content).trim();
		if (raw) return raw;
		if (entry.message.role === "bashExecution" && entry.message.command?.trim()) {
			return entry.message.command.trim();
		}
		if (entry.message.errorMessage?.trim()) return entry.message.errorMessage.trim();
	}
	if (entry.type === "branch_summary" && entry.summary?.trim()) return entry.summary.trim();
	if (entry.type === "custom_message") {
		const raw = textContent(entry.content).trim();
		if (raw) return raw;
	}
	return rowText(node, toolCalls).text;
}

/** 工具调用的参数摘要（结果为空时作为回退）。 */
function toolSummary(args: Record<string, unknown>): string {
	const first = (keys: string[]) =>
		keys.map((key) => args[key]).find((value) => typeof value === "string" && value) as string | undefined;
	const main = first(["path", "file_path", "pattern", "command", "query", "url", "directory", "target"]);
	if (main)
		return `${main}`
			.replace(/[\n\t]/g, " ")
			.trim()
			.slice(0, 80);
	const json = JSON.stringify(args);
	return json.length > 40 ? `${json.slice(0, 40)}…` : json;
}

export type RowText = { kind: "user" | "assistant" | "tool" | "info"; role?: string; text: string };

/** 行文案：角色与摘要。kind 决定配色。 */
export function rowText(
	node: TreeNode,
	toolCalls: Map<string, { name: string; arguments: Record<string, unknown> }>,
): RowText {
	const entry = node.entry;
	if (entry.type === "message" && entry.message) {
		const message = entry.message;
		if (message.role === "user")
			return { kind: "user", role: "user:", text: shorten(textContent(message.content)) || "（图片消息）" };
		if (message.role === "assistant") {
			const text = shorten(textContent(message.content));
			if (text) return { kind: "assistant", role: "assistant:", text };
			if (message.stopReason === "aborted") return { kind: "assistant", role: "assistant:", text: "（已停止）" };
			if (message.steered) return { kind: "assistant", role: "assistant:", text: "（已转向新指令）" };
			if (message.errorMessage)
				return { kind: "assistant", role: "assistant:", text: shorten(message.errorMessage, 80) };
			return { kind: "assistant", role: "assistant:", text: "（无文本回复）" };
		}
		if (message.role === "toolResult") {
			const call = message.toolCallId ? toolCalls.get(message.toolCallId) : undefined;
			const name = call?.name ?? message.toolName ?? "tool";
			// 行内先给结果首行（便于辨认这一步返回了什么），结果为空时回退到参数摘要。
			const summary = shorten(textContent(message.content), 120) || (call ? toolSummary(call.arguments) : "");
			return { kind: "tool", text: `[${name}]${summary ? ` ${summary}` : ""}` };
		}
		if (message.role === "bashExecution")
			return { kind: "tool", text: `[bash] ${shorten(message.command ?? "", 80)}` };
		return { kind: "info", text: `[${message.role}]` };
	}
	if (entry.type === "custom_message") {
		const tag =
			entry.customType === "cst-env-snapshot"
				? "环境信息"
				: entry.customType === "cst-runbook-exec"
					? "命令执行"
					: (entry.customType ?? "custom");
		return { kind: "info", text: `[${tag}] ${shorten(textContent(entry.content))}` };
	}
	if (entry.type === "compaction")
		return { kind: "info", text: `压缩 · ${Math.round((entry.tokensBefore ?? 0) / 1000)}k tokens` };
	if (entry.type === "branch_summary") return { kind: "info", text: `分支总结 · ${shorten(entry.summary ?? "")}` };
	if (entry.type === "session_info") return { kind: "info", text: `[标题: ${entry.name ?? "空"}]` };
	if (entry.type === "model_change") return { kind: "info", text: `[模型: ${entry.modelId ?? ""}]` };
	if (entry.type === "thinking_level_change")
		return { kind: "info", text: `[思考强度: ${entry.thinkingLevel ?? ""}]` };
	if (entry.type === "label") return { kind: "info", text: `[标记: ${entry.label ?? "(已清除)"}]` };
	return { kind: "info", text: `[${entry.type}]` };
}

/** 从 assistant 消息中提取工具调用，供工具结果行查名与参数。 */
export function collectToolCalls(roots: TreeNode[]): Map<string, { name: string; arguments: Record<string, unknown> }> {
	const map = new Map<string, { name: string; arguments: Record<string, unknown> }>();
	for (const node of preorder(roots)) {
		const content = node.entry.message?.content;
		if (node.entry.type === "message" && node.entry.message?.role === "assistant" && Array.isArray(content)) {
			for (const block of content) {
				if (typeof block === "object" && block !== null && (block as { type?: unknown }).type === "toolCall") {
					const call = block as { id: string; name: string; arguments: Record<string, unknown> };
					map.set(call.id, { name: call.name, arguments: call.arguments });
				}
			}
		}
	}
	return map;
}

/** 搜索：按行文案、标记与角色匹配全部查询词。 */
export function matchesSearch(node: TreeNode, text: RowText, query: string): boolean {
	const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
	if (!tokens.length) return true;
	const haystack = `${node.label ?? ""} ${text.role ?? ""} ${text.text}`.toLowerCase();
	return tokens.every((token) => haystack.includes(token));
}
