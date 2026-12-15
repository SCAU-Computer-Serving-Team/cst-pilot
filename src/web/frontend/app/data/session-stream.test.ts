import assert from "node:assert/strict";
import { test } from "node:test";
import { applyCodemodeProgress, commitMessage, containsAssistant } from "./session-stream.ts";
import type { Message, SessionDetail } from "./web-state.ts";

test("脚本进度仅更新复用工具 ID 的最新一轮", () => {
	const call = { type: "toolCall" as const, name: "codemode", id: "reused", arguments: { code: "return 1;" } };
	const previous: Message = {
		role: "assistant",
		timestamp: 2,
		content: [{ ...call, execution: { startedAt: 3, endedAt: 4 } }],
	};
	const current: Message = { role: "assistant", timestamp: 5, content: [call] };
	const initial = commitMessage(commitMessage(state(), previous), current);
	const progress = applyCodemodeProgress(initial, call.id, 6, { calls: [] });
	assert.equal(progress.entries[1].message, previous);
	assert.deepEqual(progress.entries[2].message.content, [
		{ ...call, execution: { startedAt: 6, partialDetails: { calls: [] } } },
	]);
	assert.equal(progress.messages[2], progress.entries[2].message);
});

const state = (): SessionDetail => ({
	id: "a",
	messages: [{ role: "user", content: "问题", timestamp: 1 }],
	entries: [{ id: "u", message: { role: "user", content: "问题", timestamp: 1 } }],
	running: true,
	queue: { version: 0, items: [], paused: false },
	ui: [],
});
test("同毫秒内不同发送不合并，剥图重放不覆盖完整附图", () => {
	const image = { type: "image" as const, mimeType: "image/png", data: "data" };
	const first: Message = { role: "user", clientMessageId: "a", content: [image], timestamp: 2 };
	const second: Message = { role: "user", clientMessageId: "b", content: "下一条", timestamp: 2 };
	const combined = commitMessage(commitMessage(state(), first), second);
	assert.equal(combined.entries.length, 3);
	const replay = commitMessage(combined, { ...first, content: [], contentPending: true });
	assert.equal(replay.entries[1]?.message, first);
	assert.equal(replay.entries[2]?.message, second);
});

test("结束事件直接承接完整正文，重放不重复，并保留服务端条目 ID", () => {
	const end: Message = { role: "assistant", content: "正文完整结论", timestamp: 2, stopReason: "stop" };
	const first = commitMessage(state(), end);
	assert.equal(first.entries.at(-1)?.message.content, end.content);
	assert.equal(containsAssistant(first, end), true);
	const repeated = commitMessage(first, end);
	assert.equal(repeated.messages.length, 2);
	assert.equal(repeated.entries.length, 2);
	first.entries[1].id = "persisted";
	assert.equal(commitMessage(first, end).entries[1].id, "persisted");
	const user: Message = { role: "user", content: "下一轮", timestamp: 3 };
	const accepted = commitMessage(first, user);
	assert.equal(accepted.entries.at(-1)?.message, user, "新一轮用户消息先进入展示，再承接快速回复");
	assert.equal(commitMessage(accepted, user).messages.length, 3);
});
