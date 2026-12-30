import assert from "node:assert/strict";
import { test } from "node:test";
import { initialWorkingGate, resolveWorkingGate, WORKING_ROW_DELAY_MS } from "./working-delay.ts";

test("等待行延迟门控为 300ms，300ms 内到达内容则永久跳过等待态", () => {
	assert.equal(WORKING_ROW_DELAY_MS, 300);

	// 实时新轮次且尚未有首字/过程块：先进入延迟门控，不立即挂载等待行。
	const start = initialWorkingGate({ live: true, hasContent: false, exportFormat: false });
	assert.equal(start, "delaying");

	// 300ms 内仍无内容：保持 delaying。
	assert.equal(resolveWorkingGate(start, { live: true, hasContent: false }), "delaying");

	// 300ms 内收到首字或过程块：立即转为 skipped，且单条消息不再回退。
	const skipped = resolveWorkingGate(start, { live: true, hasContent: true });
	assert.equal(skipped, "skipped");
	assert.equal(resolveWorkingGate(skipped, { live: true, hasContent: false }), "skipped");
	assert.equal(resolveWorkingGate(skipped, { live: false, hasContent: true }), "skipped");

	// 若超过 300ms 才展示等待行（shown），收到内容或结束后也不重播。
	assert.equal(resolveWorkingGate("shown", { live: true, hasContent: true }), "shown");
	assert.equal(resolveWorkingGate("shown", { live: false, hasContent: true }), "shown");

	// 历史轮次与导出模式直接处于 shown，不触发延迟门控。
	assert.equal(initialWorkingGate({ live: false, hasContent: false, exportFormat: false }), "shown");
	assert.equal(initialWorkingGate({ live: true, hasContent: false, exportFormat: true }), "shown");
	assert.equal(initialWorkingGate({ live: true, hasContent: true, exportFormat: false }), "skipped");
});
