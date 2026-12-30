import assert from "node:assert/strict";
import { test } from "node:test";
import type { OutgoingMessage } from "../data/message-outbox.ts";
import type { ContentPart, Message, QueueItem } from "../data/web-state.ts";
import {
	activeShownTurnIndex,
	activeTurnIndex,
	assistantErrors,
	conversationDelivery,
	formatDuration,
	formatDurationDecimal,
	formatLiveSeconds,
	formatSkillUserText,
	groupTurns,
	isConversationMessage,
	liveElapsedDurationMs,
	orderedParts,
	splitTurn,
	type TurnEntry,
	visibleQueueItems,
} from "./conversation-parts.ts";

test("导出保留后续回复覆盖的错误并识别无详情错误，且不把主动中止当作异常", () => {
	const turn = {
		assistants: [
			{ id: "timeout", message: { role: "assistant", content: [], timestamp: 1, errorMessage: "timeout" } },
			{ id: "failed", message: { role: "assistant", content: [], timestamp: 2, stopReason: "error" } },
			{
				id: "aborted",
				message: {
					role: "assistant",
					content: [],
					timestamp: 2.5,
					stopReason: "aborted",
					errorMessage: "Request was aborted",
				},
			},
			{ id: "ok", message: { role: "assistant", content: "恢复成功", timestamp: 3 } },
		] satisfies TurnEntry[],
	};
	assert.deepEqual(assistantErrors(turn, false), []);
	assert.deepEqual(
		assistantErrors(turn, true).map(({ id }) => id),
		["timeout", "failed"],
	);
	const abortedOnly = {
		assistants: [
			{
				id: "aborted-only",
				message: {
					role: "assistant",
					content: "半截内容",
					timestamp: 4,
					stopReason: "aborted",
					errorMessage: "Request was aborted",
				},
			},
		] satisfies TurnEntry[],
	};
	assert.deepEqual(assistantErrors(abortedOnly, false), []);
	assert.deepEqual(assistantErrors(abortedOnly, true), []);
});

test("formatSkillUserText 折叠展开后的 skill XML 块", () => {
	assert.equal(
		formatSkillUserText('<skill name="disk" location="/a/SKILL.md">\n# Skill\n</skill>\n\n查看 C 盘'),
		"/skill:disk 查看 C 盘",
	);
	assert.equal(formatSkillUserText('<skill name="runbook" location="/b">\nbody\n</skill>'), "/skill:runbook");
	assert.equal(formatSkillUserText("普通提问"), "普通提问");
});

const call = (id: string, name = "disk"): ContentPart => ({ type: "toolCall", id, name, arguments: {} });
test("assistant prose stays before and after the corresponding tool calls", () => {
	const parts = orderedParts([
		{ type: "thinking", thinking: "why" },
		{ type: "text", text: "下面联网搜索这两款的详细资料：" },
		call("a", "web_search"),
		{ type: "text", text: "查询后的结论" },
		call("b"),
		call("c"),
	]);
	assert.deepEqual(
		parts.map((part) => part.kind),
		["thinking", "text", "special", "text", "tools"],
	);
	assert.equal(parts[1].kind === "text" && parts[1].text, "下面联网搜索这两款的详细资料：");
	assert.equal(parts[4].kind === "tools" && parts[4].calls.length, 2);
});

test("助手附图保留顺序，并分隔相邻的工具分组", () => {
	const image: ContentPart = { type: "image", mimeType: "image/png", data: "fixture" };
	const parts = orderedParts([call("before"), image, call("after"), { type: "text", text: "最后正文" }]);
	assert.deepEqual(
		parts.map((part) => part.kind),
		["tools", "image", "tools", "text"],
	);
	assert.deepEqual(parts[1], { kind: "image", part: image });
});

test("发送、排队、投递交接时始终只有一处呈现消息", () => {
	const item: OutgoingMessage = {
		id: "m",
		createdAt: 1,
		fromHome: false,
		text: "截图",
		serialized: "截图",
		attempted: true,
		images: ["image"],
		state: "accepted",
	};
	const frame = (status: QueueItem["status"], running: boolean, committed = false) =>
		conversationDelivery(
			[item],
			[
				{
					id: "m",
					text: "截图",
					images: [],
					delivery: "queue",
					sequence: 1,
					status,
				},
			],
			running,
			false,
			new Set(committed ? ["m"] : []),
		);
	assert.deepEqual(frame("pending", false).outgoing, [item]);
	assert.equal(frame("pending", false).queueItems.length, 0);
	assert.deepEqual(frame("pending", true).outgoing, []);
	assert.equal(frame("pending", true).queueItems.length, 1);
	assert.deepEqual(frame("delivering", true).outgoing, [item]);
	assert.equal(frame("delivering", true).queueItems.length, 0);
	assert.equal(frame("pending", true, true).queueItems.length, 0);
});

test("a direct submission is never rendered as a queued follow-up", () => {
	const make = (status: "pending" | "failed", id: string, delivery: "direct" | "queue") => ({
		id,
		status,
		delivery,
		text: id,
		sequence: 1,
		images: [],
	});
	assert.deepEqual(visibleQueueItems([make("pending", "first", "direct")]), []);
	assert.deepEqual(
		visibleQueueItems([make("pending", "later", "queue")]).map((item) => item.id),
		["later"],
	);
	assert.deepEqual(
		visibleQueueItems([make("pending", "first", "direct"), make("pending", "later", "queue")]).map((item) => item.id),
		["later"],
	);
	assert.deepEqual(
		visibleQueueItems([make("failed", "no-message", "direct")]).map((item) => item.id),
		["no-message"],
	);
	assert.deepEqual(
		visibleQueueItems([{ ...make("failed", "failed-q", "queue"), uncertain: true }]).map((item) => item.id),
		["failed-q"],
	);
});

test("delivering steer items stay pinned at the top of the queue until committed", () => {
	const items = [
		{ id: "q1", status: "pending" as const, delivery: "queue" as const, text: "排队一", sequence: 1, images: [] },
		{
			id: "s1",
			status: "delivering" as const,
			delivery: "steer" as const,
			text: "立即插队",
			sequence: 2,
			images: [],
		},
		{ id: "d1", status: "delivering" as const, delivery: "direct" as const, text: "直发", sequence: 3, images: [] },
		{ id: "q2", status: "pending" as const, delivery: "queue" as const, text: "排队二", sequence: 4, images: [] },
	];
	assert.deepEqual(
		visibleQueueItems(items).map((item) => item.id),
		["s1", "q1", "q2"],
	);
	const steerOut: OutgoingMessage = {
		id: "s1",
		createdAt: 1,
		fromHome: false,
		text: "立即插队",
		serialized: "立即插队",
		attempted: true,
		images: [],
		state: "sending",
	};
	const waiting = conversationDelivery([steerOut], items, true, false, new Set());
	assert.deepEqual(
		waiting.queueItems.map((item) => item.id),
		["s1", "q1", "q2"],
	);
	assert.deepEqual(waiting.outgoing, []);
	const committed = conversationDelivery([steerOut], items, true, false, new Set(["s1"]));
	assert.deepEqual(
		committed.queueItems.map((item) => item.id),
		["q1", "q2"],
	);
	assert.deepEqual(
		assistantErrors(
			{
				assistants: [
					{
						id: "a1",
						message: {
							role: "assistant",
							content: "部分正文",
							timestamp: 2,
							stopReason: "stop",
							steered: true,
						},
					},
				],
			},
			false,
		),
		[],
	);
});

const entry = (
	role: "user" | "assistant",
	timestamp: number,
	content: Message["content"],
	stopReason?: string,
): TurnEntry => ({ message: { role, content, timestamp, ...(stopReason ? { stopReason } : {}) } });

test("groupTurns groups assistant messages under the preceding user message", () => {
	const turns = groupTurns([
		entry("user", 1, "你好"),
		entry("assistant", 2, "收到"),
		entry("assistant", 3, "继续"),
		entry("user", 4, "再来"),
	]);
	assert.equal(turns.length, 2);
	assert.deepEqual(
		turns[0].assistants.map((item) => item.message.timestamp),
		[2, 3],
	);
	assert.equal(turns[1].assistants.length, 0);
});

const summary = (timestamp: number, text: string): TurnEntry => ({
	message: { role: "branchSummary", content: "", summary: text, timestamp },
});

test("a branch summary is its own block and never swallows the message after it", () => {
	const turns = groupTurns([entry("user", 1, "旧分支"), summary(2, "小结"), entry("assistant", 3, "新分支的回答")]);
	assert.equal(turns.length, 3);
	assert.deepEqual(turns[1].assistants, []);
	assert.equal(turns[1].summary?.message.summary, "小结");
	assert.equal(turns[2].summary, undefined);
	assert.equal(turns[2].assistants.length, 1);
});

test("branch summary blocks do not shift the live turn", () => {
	assert.equal(activeTurnIndex(groupTurns([entry("user", 1, "问题"), summary(2, "小结")]), true), 0);
	const turns = groupTurns([
		entry("user", 1, "问题"),
		entry("assistant", 2, "答", "endTurn"),
		summary(3, "小结"),
		entry("user", 4, "追问"),
	]);
	assert.equal(turns.length, 3);
	assert.equal(activeTurnIndex(turns, true), 2);
});

test("splitTurn keeps only the trailing text of the last assistant message outside the process", () => {
	const { process, finalText } = splitTurn([
		entry(
			"assistant",
			1,
			[{ type: "thinking", thinking: "t" }, call("a", "web_search"), { type: "text", text: "中间正文" }],
			"toolUse",
		),
		entry("assistant", 2, [{ type: "text", text: "最后正文" }], "stop"),
	]);
	assert.deepEqual(
		process.map((item) => item.part.kind),
		["thinking", "special", "text"],
	);
	assert.equal(finalText, "最后正文");
});

test("splitTurn keeps final prose visible when reasoning follows it in the provider message", () => {
	const { process, finalText } = splitTurn([
		entry(
			"assistant",
			1,
			[
				{ type: "text", text: "最后正文" },
				{ type: "thinking", thinking: "思考" },
			],
			"stop",
		),
	]);
	assert.equal(finalText, "最后正文");
	assert.deepEqual(
		process.map((item) => item.part.kind),
		["thinking"],
	);
	const unfinished = splitTurn([
		entry(
			"assistant",
			1,
			[{ type: "text", text: "检查前说明" }, { type: "thinking", thinking: "思考" }, call("a")],
			"toolUse",
		),
	]);
	assert.equal(unfinished.finalText, "");
	assert.deepEqual(
		unfinished.process.map((item) => item.part.kind),
		["text", "thinking", "tools"],
	);
});

test("splitTurn leaves everything in the process when the turn has no final text", () => {
	const { process, finalText } = splitTurn([entry("assistant", 1, [call("a")], "toolUse")]);
	assert.equal(process.length, 1);
	assert.equal(finalText, "");
});

test("activeTurnIndex follows the running turn", () => {
	const waiting = groupTurns([entry("user", 1, "一"), entry("assistant", 2, "答", "stop"), entry("user", 3, "二")]);
	assert.equal(activeTurnIndex(waiting, true), 1);
	assert.equal(activeTurnIndex(waiting, false), -1);
	const steering = groupTurns([
		entry("user", 1, "一"),
		entry("assistant", 2, [call("a")], "toolUse"),
		entry("user", 3, "插话"),
	]);
	assert.equal(activeTurnIndex(steering, true), 1);
});

test("activeTurnIndex never hands the live turn to a truncated tail", () => {
	// /tree 回退到工具调用节点后分支以 toolUse 收尾，接着发新消息：运行中的是新轮次，
	// 旧轮次的计时从它自己的时间戳起算会横跨整段时间。
	const truncated = groupTurns([
		entry("user", 1_000, "先看一下磁盘"),
		entry("assistant", 1_100, [call("a", "disk")], "toolUse"),
		entry("user", 7_900_000, "继续"),
	]);
	assert.equal(activeTurnIndex(truncated, true), 1);
	assert.equal(activeTurnIndex(truncated, false), -1);
});

test("formatDuration rounds to seconds and switches to minutes past sixty", () => {
	assert.equal(formatDuration(300), "不足 1 秒");
	assert.equal(formatDuration(1200), "1 秒");
	assert.equal(formatDuration(59_000), "59 秒");
	assert.equal(formatDuration(65_000), "1 分 5 秒");
	assert.equal(formatDuration(120_000), "2 分钟");
});

test("liveElapsedDurationMs ticks on whole-second boundaries starting at 1s", () => {
	assert.equal(liveElapsedDurationMs(-50), 1000);
	assert.equal(liveElapsedDurationMs(0), 1000);
	assert.equal(liveElapsedDurationMs(999), 1000);
	assert.equal(liveElapsedDurationMs(1000), 2000);
	assert.equal(liveElapsedDurationMs(2999), 3000);
	assert.equal(formatDuration(liveElapsedDurationMs(0)), "1 秒");
	assert.equal(formatDuration(liveElapsedDurationMs(1000)), "2 秒");
	assert.equal(formatDurationDecimal(0), "0.0s");
	assert.equal(formatDurationDecimal(3440), "3.4s");
	assert.equal(formatDurationDecimal(3450), "3.5s");
	assert.equal(formatLiveSeconds(0), "1s");
	assert.equal(formatLiveSeconds(999), "1s");
	assert.equal(formatLiveSeconds(1000), "2s");
});

test("activeShownTurnIndex keeps new turn active across agent_start race without hijacking settled or in-progress turns", () => {
	const settled = groupTurns([entry("user", 1, "旧问题"), entry("assistant", 2, "旧回答", "stop")]);
	const inProgressNoReply = groupTurns([entry("user", 1, "进行中问题")]);
	const inProgressToolUse = groupTurns([entry("user", 1, "工具中问题"), entry("assistant", 2, "调用中", "toolUse")]);

	assert.equal(activeShownTurnIndex(settled, [], false), -1);
	assert.equal(activeShownTurnIndex(settled, ["sending"], false), 1);
	assert.equal(activeShownTurnIndex(settled, ["waiting"], false), 1);
	assert.equal(activeShownTurnIndex(settled, ["accepted"], false), 1);
	assert.equal(activeShownTurnIndex(settled, ["failed"], false), -1);
	assert.equal(activeShownTurnIndex(settled, ["unknown"], false), -1);

	// 服务端先发出 agent_start、新用户消息尚未进入 entries 时：保持新乐观轮次激活，不卸载或误标已完成旧轮次
	assert.equal(activeShownTurnIndex([], ["sending"], true), 0);
	assert.equal(activeShownTurnIndex(settled, ["sending"], true), 1);
	assert.equal(activeShownTurnIndex(settled, ["waiting"], true), 1);
	assert.equal(activeShownTurnIndex(settled, ["accepted"], true), 1);

	// 服务端正在执行未完成旧轮次时：排队中的乐观消息不会抢占当前工作轮次
	assert.equal(activeShownTurnIndex(inProgressNoReply, ["waiting"], true), 0);
	assert.equal(activeShownTurnIndex(inProgressToolUse, ["waiting"], true), 0);

	// 无待发乐观消息且服务端在运行（如重试/自动重试）：继续激活末尾正式轮次
	assert.equal(activeShownTurnIndex(settled, [], true), 0);
});

test("isConversationMessage and groupTurns omit system metadata while preserving orphan assistant turns", () => {
	const rawSystemInit = {
		id: "sys-1",
		message: { role: "system", content: "", timestamp: 1 } as unknown as Message,
	};
	const rawSystemMid = {
		id: "sys-2",
		message: { role: "system", content: "", timestamp: 4 } as unknown as Message,
	};
	const rawToolResult = {
		id: "tr-1",
		message: { role: "toolResult" as const, toolCallId: "c1", content: "ok", timestamp: 3 },
	};

	assert.equal(isConversationMessage(rawSystemInit.message), false);
	assert.equal(isConversationMessage(rawToolResult.message), false);
	assert.equal(isConversationMessage(entry("user", 2, "问题").message), true);
	assert.equal(isConversationMessage(entry("assistant", 3, "回答").message), true);
	assert.equal(isConversationMessage(summary(5, "摘要").message), true);

	// Leading and mid-conversation system entries must never create a phantom leading turn or attach to assistants.
	const turnsWithSystem = groupTurns([
		rawSystemInit,
		entry("user", 2, "首轮提问"),
		entry("assistant", 3, "首轮回答", "stop"),
		rawSystemMid,
		entry("user", 5, "次轮提问"),
		entry("assistant", 6, "次轮回答", "stop"),
	]);
	assert.equal(turnsWithSystem.length, 2);
	assert.equal(turnsWithSystem[0].user?.message.timestamp, 2);
	assert.deepEqual(
		turnsWithSystem[0].assistants.map((item) => item.message.timestamp),
		[3],
	);
	assert.equal(turnsWithSystem[1].user?.message.timestamp, 5);
	assert.deepEqual(
		turnsWithSystem[1].assistants.map((item) => item.message.timestamp),
		[6],
	);

	// Legitimate leading orphan assistant messages (truncated history, tool-only, error, aborted) remain intact.
	const orphanTurns = groupTurns([
		rawSystemInit,
		entry("assistant", 10, [call("c-orphan")], "toolUse"),
		summary(11, "分支摘要"),
		entry("assistant", 12, "", "aborted"),
	]);
	assert.equal(orphanTurns.length, 3);
	assert.equal(orphanTurns[0].user, undefined);
	assert.deepEqual(
		orphanTurns[0].assistants.map((item) => item.message.timestamp),
		[10],
	);
	assert.equal(orphanTurns[1].summary?.message.summary, "分支摘要");
	assert.equal(orphanTurns[2].user, undefined);
	assert.deepEqual(
		orphanTurns[2].assistants.map((item) => item.message.timestamp),
		[12],
	);
});
