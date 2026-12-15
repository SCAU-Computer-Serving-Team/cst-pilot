import assert from "node:assert/strict";
import { test } from "node:test";
import { rewindAndResendUserTurn } from "./retry-user-turn.ts";

test("超长改稿在 /tree/navigate 和发件箱入列前被拒绝", async (t) => {
	const fetch = t.mock.method(globalThis, "fetch", async () => Response.json({ cancelled: true }));
	const calls: string[] = [];
	const outbox = {
		verifyWritable: () => calls.push("verify"),
		enqueue: () => calls.push("enqueue"),
	};
	const draft = "a".repeat(100_001);
	await assert.rejects(rewindAndResendUserTurn("s1", "u1", draft, [], outbox), /消息不能超过 100000 个字符/);
	assert.equal(fetch.mock.callCount(), 0);
	assert.deepEqual(calls, []);
});

test("100000 字符的改稿可以进入分支导航", async (t) => {
	const fetch = t.mock.method(globalThis, "fetch", async () => Response.json({ cancelled: true }));
	const calls: string[] = [];
	const outbox = {
		verifyWritable: () => calls.push("verify"),
		enqueue: () => calls.push("enqueue"),
	};
	assert.equal(await rewindAndResendUserTurn("s1", "u1", "a".repeat(100_000), [], outbox), false);
	assert.equal(fetch.mock.callCount(), 1);
	assert.equal(fetch.mock.calls[0]?.arguments[0], "/api/sessions/s1/tree/navigate");
	assert.deepEqual(calls, ["verify"]);
});
