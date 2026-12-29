import assert from "node:assert/strict";
import { test } from "node:test";
import type { ContentPart, Message } from "../data/web-state.ts";
import { splitTurn, type TurnEntry, type TurnPart } from "./conversation-parts.ts";
import {
	groupVisibleParts,
	hasExpandableProcessItems,
	mergeConsecutiveToolParts,
	processSegmentLabel,
	turnSegments,
} from "./turn-segments.ts";

const entry: TurnEntry = {
	id: "entry",
	message: {
		role: "assistant",
		timestamp: 1,
		content: [
			{ type: "toolCall", name: "read", id: "read-1", arguments: {} },
			{ type: "toolCall", name: "sys", id: "sys", arguments: {} },
			{ type: "text", text: "中间正文" },
			{ type: "toolCall", name: "read", id: "read-2", arguments: {} },
			{ type: "text", text: "最终正文" },
		],
	},
};
const done: Message = { role: "toolResult", timestamp: 2, content: "done" };
const empty = new Map<string, Map<string, Message>>();
const partsOf = (content: ContentPart[]): TurnPart[] =>
	splitTurn([{ ...entry, message: { ...entry.message, content } }]).process;

test("特殊工具两侧过程分开，中间正文常驻外显不被工具段折叠", () => {
	const split = splitTurn([entry]);
	assert.equal(split.finalText, "最终正文");
	const segments = turnSegments(split.process);
	assert.deepEqual(
		segments.map((segment) => segment.kind),
		["process", "visible", "process"],
	);
	assert.deepEqual(
		segments[1]?.parts.map((part) => part.part.kind),
		["special", "text"],
	);
	assert.deepEqual(
		segments[2]?.parts.map((part) => part.part.kind),
		["tools"],
	);
});

test("助手附图在过程外呈现，并保留两侧工具的分段", () => {
	const segments = turnSegments(
		partsOf([
			{ type: "toolCall", name: "read", id: "before-image", arguments: {} },
			{ type: "image", mimeType: "image/png", data: "fixture" },
			{ type: "toolCall", name: "read", id: "after-image", arguments: {} },
			{ type: "text", text: "最终正文" },
		]),
	);
	assert.deepEqual(
		segments.map((segment) => segment.kind),
		["process", "visible", "process"],
	);
	assert.equal(segments[1]?.parts[0]?.part.kind, "image");
});

test("过程计数只统计本段普通工具，失败调用计入已结束次数，图片不计入", () => {
	const segments = turnSegments(splitTurn([entry]).process);
	const results = new Map([
		[
			"entry",
			new Map([
				["read-1", done],
				["sys", done],
			]),
		],
	]);
	assert.equal(processSegmentLabel(segments[0]!.parts, results, false), "已完成 1 次工具调用");
	assert.equal(processSegmentLabel(segments[1]!.parts, results, false), undefined);
	assert.equal(processSegmentLabel(segments[2]!.parts, results, false), "检查未完成");
	results.get("entry")!.set("read-2", { ...done, isError: true });
	assert.equal(processSegmentLabel(segments[2]!.parts, results, false), "已完成 1 次工具调用");
	assert.equal(
		processSegmentLabel(segments[2]!.parts, new Map([["other-entry", results.get("entry")!]]), false),
		"检查未完成",
	);
	results
		.get("entry")!
		.set("read-2", { ...done, content: [{ type: "image", data: "fixture", mimeType: "image/png" }] });
	assert.equal(processSegmentLabel(segments[2]!.parts, results, false), "处理过程");
});

test("未返回的普通工具显示进行中或中断，部分完成保留实际进度", () => {
	const parts = partsOf([
		{ type: "toolCall", name: "read", id: "read-1", arguments: {} },
		{ type: "toolCall", name: "disk", id: "disk", arguments: {} },
	]);
	assert.equal(processSegmentLabel(parts, empty, true), "正在调用 2 个工具");
	assert.equal(processSegmentLabel(parts, empty, false), "检查未完成");
	const results = new Map([["entry", new Map([["read-1", done]])]]);
	assert.equal(processSegmentLabel(parts, results, true), "已完成 1 / 2 次工具调用");
	assert.equal(processSegmentLabel(parts, results, false), "已完成 1 / 2 次工具调用");
	results.get("entry")!.set("disk", { ...done, isError: true });
	assert.equal(processSegmentLabel(parts, results, false), "已完成 2 次工具调用");
});

for (const [name, args] of [
	["web_search", {}],
	["sys", {}],
	["sys", { scope: "overview" }],
	["runbook", {}],
	["bitlocker", { scope: "unlock" }],
	["bitlocker", { scope: "decrypt" }],
] as const) {
	test(`${name} ${"scope" in args ? args.scope : ""}：独立呈现，中间正文外显，后续思考不显示零次工具调用`, () => {
		const content: ContentPart[] = [
			{ type: "toolCall", name, id: "special-1", arguments: args },
			{ type: "thinking", thinking: "保留工具之后的思考" },
			{ type: "toolCall", name, id: "special-2", arguments: args },
			{ type: "text", text: "保留中间正文" },
			{ type: "thinking", thinking: "" },
			{ type: "text", text: "最终回答" },
		];
		const split = splitTurn([{ ...entry, message: { ...entry.message, content } }]);
		assert.equal(split.finalText, "最终回答");
		const segments = turnSegments(split.process);
		assert.deepEqual(
			segments.map((segment) => segment.kind),
			["process", "visible", "process", "visible", "process"],
		);
		assert.equal(segments[0]?.key, "process-start");
		assert.deepEqual(
			segments[3]?.parts.map((part) => part.part.kind),
			["special", "text"],
		);
		for (const live of [true, false]) {
			assert.equal(processSegmentLabel(segments[2]!.parts, empty, live), "思考过程");
			assert.equal(processSegmentLabel(segments[4]!.parts, empty, live), undefined);
		}
	});
}

test("空的后续过程不创建入口；已脱敏的思考保留不可用提示", () => {
	const parts = partsOf([{ type: "thinking", thinking: "\n " }]);
	assert.equal(processSegmentLabel(parts, empty, true), undefined);
	assert.equal(processSegmentLabel(parts, empty, false), undefined);
	const redacted = partsOf([{ type: "thinking", thinking: "", redacted: true }]);
	assert.equal(processSegmentLabel(redacted, empty, false), "思考过程");
});

test("纯正文与仅特殊工具轮次保留工作时长入口", () => {
	assert.equal(turnSegments([])[0]?.key, "process-start");
	const segments = turnSegments(partsOf([{ type: "toolCall", name: "sys", id: "s", arguments: {} }]));
	assert.deepEqual(
		segments.map((segment) => segment.kind),
		["process", "visible"],
	);
});

test("跨相邻助手消息合并连续工具时保留各自配对结果，重复 callId 不串用", () => {
	const firstEntry: TurnEntry = {
		id: "asst-1",
		message: {
			role: "assistant",
			timestamp: 10,
			content: [{ type: "toolCall", name: "ls", id: "call-dup", arguments: { path: "C:\\" } }],
		},
	};
	const secondEntry: TurnEntry = {
		id: "asst-2",
		message: {
			role: "assistant",
			timestamp: 20,
			content: [{ type: "toolCall", name: "ls", id: "call-dup", arguments: { path: "D:\\" } }],
		},
	};
	const firstResult: Message = { role: "toolResult", timestamp: 11, content: "first-result" };
	const secondResult: Message = { role: "toolResult", timestamp: 21, content: "second-result" };
	const results = new Map<string, Map<string, Message>>([
		["asst-1", new Map([["call-dup", firstResult]])],
		["asst-2", new Map([["call-dup", secondResult]])],
	]);
	const merged = mergeConsecutiveToolParts(splitTurn([firstEntry, secondEntry]).process, results);
	assert.equal(merged.length, 1);
	assert.equal(merged[0]?.kind, "tools");
	if (merged[0]?.kind === "tools") {
		assert.equal(merged[0].items.length, 2);
		assert.equal(merged[0].items[0]?.result?.content, "first-result");
		assert.equal(merged[0].items[1]?.result?.content, "second-result");
	}
});

test("同轮连续 codemode 即使间隔纯思考段也合并为单张可翻页大卡且保留思考内容", () => {
	const segments = turnSegments(
		partsOf([
			{ type: "thinking", thinking: "步骤 1" },
			{ type: "toolCall", name: "codemode", id: "cm-1", arguments: { code: "return 1;" } },
			{ type: "thinking", thinking: "步骤 2" },
			{ type: "toolCall", name: "codemode", id: "cm-2", arguments: { code: "return 2;" } },
			{ type: "text", text: "中间说明" },
			{ type: "toolCall", name: "codemode", id: "cm-3", arguments: { code: "return 3;" } },
			{ type: "text", text: "最终回答" },
		]),
	);
	assert.deepEqual(
		segments.map((s) => s.kind),
		["process", "visible"],
	);
	assert.equal(segments[0]?.parts.length, 2);
	const grouped = groupVisibleParts(segments[1]!.parts);
	assert.equal(grouped.length, 3);
	assert.equal(grouped[0]?.kind, "codemode-group");
	if (grouped[0]?.kind === "codemode-group") {
		assert.deepEqual(
			grouped[0].items.map((it) => it.part.call.id),
			["cm-1", "cm-2"],
		);
	}
	assert.equal(grouped[1]?.kind, "part");
	assert.equal(grouped[2]?.kind, "codemode-group");
});

test("同轮多条 codemode 间穿插 pwsh/read 等普通可折叠工具时仍合并为单卡且保留工具记录", () => {
	const segments = turnSegments(
		partsOf([
			{ type: "thinking", thinking: "步骤 1" },
			{ type: "toolCall", name: "read", id: "read-1", arguments: {} },
			{ type: "toolCall", name: "codemode", id: "cm-1", arguments: { code: "return 1;" } },
			{ type: "toolCall", name: "pwsh", id: "pwsh-1", arguments: { code: "Get-Process" } },
			{ type: "thinking", thinking: "步骤 2" },
			{ type: "toolCall", name: "codemode", id: "cm-2", arguments: { code: "return 2;" } },
			{ type: "toolCall", name: "pwsh", id: "pwsh-2", arguments: { code: "Get-Service" } },
			{ type: "toolCall", name: "codemode", id: "cm-3", arguments: { code: "return 3;" } },
			{ type: "text", text: "最终回答" },
		]),
	);
	assert.deepEqual(
		segments.map((s) => s.kind),
		["process", "visible"],
	);
	const relocatedIds = segments[0]!.parts.flatMap((tp) =>
		tp.part.kind === "tools" ? tp.part.calls.map((c) => c.id) : [],
	);
	assert.deepEqual(relocatedIds, ["read-1", "pwsh-1", "pwsh-2"]);
	const grouped = groupVisibleParts(segments[1]!.parts);
	assert.equal(grouped.length, 1);
	assert.equal(grouped[0]?.kind, "codemode-group");
	if (grouped[0]?.kind === "codemode-group") {
		assert.deepEqual(
			grouped[0].items.map((it) => it.part.call.id),
			["cm-1", "cm-2", "cm-3"],
		);
	}
});

test("空过程且仅含报错的轮次启用 omitEmptyLeadingProcess 时不注入顶部已完成分割行", () => {
	assert.deepEqual(turnSegments([], { omitEmptyLeadingProcess: true }), []);
	const withThinking = turnSegments(partsOf([{ type: "thinking", thinking: "排查原因" }]), {
		omitEmptyLeadingProcess: true,
	});
	assert.equal(withThinking.length, 1);
	assert.equal(withThinking[0]?.kind, "process");
});

test("空过程段（例如无思考无工具的失败轮次或纯正文轮次）不可折叠展开", () => {
	const emptyProcess = turnSegments([]);
	assert.equal(emptyProcess.length, 1);
	const emptyRendered = mergeConsecutiveToolParts(emptyProcess[0]!.parts, empty);
	assert.equal(hasExpandableProcessItems(emptyRendered), false);

	const thinkingProcess = turnSegments(partsOf([{ type: "thinking", thinking: "检查过程" }]));
	const thinkingRendered = mergeConsecutiveToolParts(thinkingProcess[0]!.parts, empty);
	assert.equal(hasExpandableProcessItems(thinkingRendered), true);
});
