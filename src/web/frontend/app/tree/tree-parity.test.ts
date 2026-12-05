// 分支树可见性、排序、缩进、连接符列与竖线列的纯前端单元测试。
import assert from "node:assert/strict";
import { test } from "node:test";
import { buildVisibleTree, layoutTree, type TreeEntry, type TreeNode, type ViewFilter } from "./branch-tree.ts";

type Layout = { id: string; indent: number; square: number | null; lines: number[]; blanks: number[] };

function webLayout(tree: TreeNode[], leafId: string | null, filter: ViewFilter = "default"): Layout[] {
	return layoutTree(buildVisibleTree(tree, leafId, filter), leafId).map((row) => ({
		id: row.node.entry.id,
		indent: row.displayIndent,
		square: row.showConnector ? row.connectorColumn : null,
		lines: row.gutters.filter((gutter) => gutter.show).map((gutter) => gutter.column),
		blanks: row.gutters.filter((gutter) => !gutter.show).map((gutter) => gutter.column),
	}));
}

let clock = 0;
const at = () => new Date(Date.UTC(2026, 0, 1, 0, 0, ++clock)).toISOString();
const entry = (
	id: string,
	parentId: string | null,
	rest: Omit<TreeEntry, "id" | "parentId" | "timestamp">,
): TreeNode => ({
	entry: { id, parentId, timestamp: at(), ...rest },
	children: [],
});
const user = (id: string, parentId: string | null, text: string) =>
	entry(id, parentId, { type: "message", message: { role: "user", content: [{ type: "text", text }] } });
const assistant = (id: string, parentId: string | null, text: string) =>
	entry(id, parentId, { type: "message", message: { role: "assistant", content: [{ type: "text", text }] } });
const toolResult = (id: string, parentId: string | null, text: string) =>
	entry(id, parentId, {
		type: "message",
		message: { role: "toolResult", toolName: "read", toolCallId: "c1", content: [{ type: "text", text }] },
	});
const modelChange = (id: string, parentId: string | null) =>
	entry(id, parentId, { type: "model_change", modelId: "m" });
const link = (parent: TreeNode, ...children: TreeNode[]) => {
	parent.children = children;
	return parent;
};

test("单子链不缩进、不画标记", () => {
	const a2 = assistant("a2", "u2", "第二段回答");
	const tree = [
		link(user("u1", null, "开场"), link(assistant("a1", "u1", "收到"), link(user("u2", "a1", "继续"), a2))),
	];
	assert.deepEqual(
		webLayout(tree, "a2").map((row) => [row.id, row.indent, row.square, row.lines, row.blanks]),
		[
			["u1", 0, null, [], []],
			["a1", 0, null, [], []],
			["u2", 0, null, [], []],
			["a2", 0, null, [], []],
		],
	);
});

test("分支点的子条目进一级，第一代的下一代再进一级", () => {
	const a1 = assistant("a1", "u1", "收到");
	const u2 = user("u2", "a1", "分支 A");
	const u3 = user("u3", "a1", "分支 B");
	const tree = [
		link(
			user("u1", null, "开场"),
			link(a1, link(u2, assistant("a2", "u2", "A 的回答")), link(u3, assistant("a3", "u3", "B 的回答"))),
		),
	];
	assert.deepEqual(
		webLayout(tree, "a2").map((row) => [row.id, row.indent, row.square, row.lines, row.blanks]),
		[
			["u1", 0, null, [], []],
			["a1", 0, null, [], []],
			["u2", 1, 0, [], []],
			["a2", 2, null, [0], []],
			["u3", 1, 0, [], []],
			["a3", 2, null, [], [0]],
		],
	);
});

test("两层分支：竖线按段首的末位关系延续", () => {
	const inside = link(assistant("a2", "u2", "A1"), user("u4", "a2", "A1a"), user("u5", "a2", "A1b"));
	const tree = [
		link(
			user("u1", null, "开场"),
			link(
				assistant("a1", "u1", "收到"),
				link(user("u2", "a1", "分支 A"), inside),
				link(user("u3", "a1", "分支 B"), assistant("a3", "u3", "B 的回答")),
			),
		),
	];
	assert.deepEqual(
		webLayout(tree, "u4").map((row) => [row.id, row.indent, row.square, row.lines, row.blanks]),
		[
			["u1", 0, null, [], []],
			["a1", 0, null, [], []],
			["u2", 1, 0, [], []],
			["a2", 2, null, [0], []],
			["u4", 3, 2, [0], []],
			["u5", 3, 2, [0], []],
			["u3", 1, 0, [], []],
			["a3", 2, null, [], [0]],
		],
	);
});

test("隐藏条目重挂到最近的可见祖先", () => {
	const mc = modelChange("m1", "a1");
	const tree = [
		link(
			user("u1", null, "开场"),
			link(
				assistant("a1", "u1", "收到"),
				link(user("u2", "a1", "分支 A"), assistant("a2", "u2", "A 的回答")),
				link(mc, user("u3", "m1", "分支 B")),
			),
		),
	];
	assert.deepEqual(
		webLayout(tree, "a2").map((row) => [row.id, row.indent, row.square, row.lines, row.blanks]),
		[
			["u1", 0, null, [], []],
			["a1", 0, null, [], []],
			["u2", 1, 0, [], []],
			["a2", 2, null, [0], []],
			["u3", 1, 0, [], []],
		],
	);
});

test("无正文的 assistant 与工具结果", () => {
	const tree = [
		link(
			user("u1", null, "开场"),
			link(assistant("a1", "u1", "收到"), link(toolResult("t1", "a1", "读取结果"), assistant("a2", "t1", ""))),
		),
	];
	// 当前叶为无正文 assistant 时保留可见；当叶位于工具行时隐藏无正文 assistant。
	assert.deepEqual(
		webLayout(tree, "a2").map((row) => row.id),
		["u1", "a1", "t1", "a2"],
	);
	assert.deepEqual(
		webLayout(tree, "t1").map((row) => row.id),
		["u1", "a1", "t1"],
	);
});

test("多根按虚拟根处理", () => {
	const tree = [
		link(user("u1", null, "第一条链"), assistant("a1", "u1", "回答")),
		link(user("u2", null, "第二条链"), assistant("a2", "u2", "回答")),
	];
	assert.deepEqual(
		webLayout(tree, "a2").map((row) => [row.id, row.indent, row.square, row.lines, row.blanks]),
		[
			["u2", 0, null, [], []],
			["a2", 1, null, [], []],
			["u1", 0, null, [], []],
			["a1", 1, null, [], []],
		],
	);
});

test("隐藏当前叶仍按其原始祖先路径排序", () => {
	const tree = [
		link(
			user("root", null, "开场"),
			link(user("older", "root", "旧分支"), assistant("old-answer", "older", "旧回答")),
			link(user("active", "root", "当前分支"), modelChange("hidden-leaf", "active")),
		),
	];
	assert.deepEqual(
		webLayout(tree, "hidden-leaf").map((row) => row.id),
		["root", "active", "older", "old-answer"],
	);
});

test("隐藏祖先后保持原树遍历次序，不按可见后代的时间重新排兄弟", () => {
	const root = user("root", null, "根");
	const hidden = modelChange("hidden", "root");
	const sibling = user("sibling", "root", "另一分支");
	const laterChild = user("later-child", "hidden", "隐藏祖先的后代");
	const tree = [link(root, link(hidden, laterChild), sibling)];
	assert.deepEqual(
		webLayout(tree, "root").map((row) => row.id),
		["root", "later-child", "sibling"],
	);
});

test("多根内部仍绘制真实分叉，连接符列可被不同分支点复用", () => {
	const tree = [
		link(user("r1", null, "第一根"), user("r1a", "r1", "A"), user("r1b", "r1", "B")),
		link(user("r2", null, "第二根"), user("r2a", "r2", "C"), user("r2b", "r2", "D")),
	];
	assert.equal(webLayout(tree, "r2b").filter((row) => row.square !== null).length, 4);
});

test("五档过滤均保持原始排序与可见结构", () => {
	const root = user("root", null, "开场");
	const hidden = modelChange("settings", "root");
	const other = link(user("other", "root", "另一分支"), toolResult("result", "other", "读取完成"));
	const active = link(user("active", "settings", "当前分支"), assistant("leaf", "active", "结束"));
	active.label = "重点";
	other.children[0].label = "检查";
	const tree = [link(root, link(hidden, active), other)];
	assert.deepEqual(
		webLayout(tree, "leaf", "default").map((row) => row.id),
		["root", "active", "leaf", "other", "result"],
	);
	assert.deepEqual(
		webLayout(tree, "leaf", "no-tools").map((row) => row.id),
		["root", "active", "leaf", "other"],
	);
	assert.deepEqual(
		webLayout(tree, "leaf", "user-only").map((row) => row.id),
		["root", "active", "other"],
	);
	assert.deepEqual(
		webLayout(tree, "leaf", "labeled-only").map((row) => row.id),
		["active", "result"],
	);
	assert.deepEqual(
		webLayout(tree, "leaf", "all").map((row) => row.id),
		["root", "settings", "active", "leaf", "other", "result"],
	);
});
