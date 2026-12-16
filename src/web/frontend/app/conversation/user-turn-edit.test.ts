import assert from "node:assert/strict";
import { test } from "node:test";
import { userTurnEditControls } from "./user-turn-edit.ts";

test("断流或操作忙碌期间气泡保留编辑框和草稿，只暂停确认", () => {
	const ready = { closeEditor: false, allowSubmit: true };
	assert.deepEqual(userTurnEditControls(false, false, false), ready);
	assert.deepEqual(userTurnEditControls(false, true, false), { closeEditor: false, allowSubmit: false });
	assert.deepEqual(userTurnEditControls(false, false, false), ready);
});

test("只有真正开始生成时才关闭未提交的编辑框", () => {
	assert.deepEqual(userTurnEditControls(true, false, false), { closeEditor: true, allowSubmit: false });
	assert.deepEqual(userTurnEditControls(true, true, true), { closeEditor: false, allowSubmit: false });
});
