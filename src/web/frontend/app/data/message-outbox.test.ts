import assert from "node:assert/strict";
import { test } from "node:test";
import {
	isWaitingItemBlocked,
	MessageOutbox,
	type MessageReceipt,
	OUTBOX_KEY,
	type OutboxTransport,
	parseMessageReceipt,
	parseOutbox,
} from "./message-outbox.ts";

class MemoryStorage {
	value: string | null = null;
	fail = false;
	getItem(_key: string) {
		return this.value;
	}
	setItem(_key: string, value: string) {
		if (this.fail) throw new Error("空间不足");
		this.value = value;
	}
}
function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (cause: Error) => void;
	const promise = new Promise<T>((yes, no) => {
		resolve = yes;
		reject = no;
	});
	return { promise, resolve, reject };
}
class Rejected extends Error {}
const receipt = (id: string): MessageReceipt => ({ id, delivery: "direct", status: "pending" });
const input = (id: string, sessionId: string | undefined = "s1") => ({
	id,
	sessionId,
	text: "相同内容",
	serialized: "/skill:sys 相同内容",
	skill: "sys",
	images: ["hash"],
});
const tick = () => new Promise<void>((resolve) => setImmediate(resolve));
function setup(overrides: Partial<OutboxTransport> = {}, storage = new MemoryStorage()) {
	const sent: string[] = [];
	const outbox = new MessageOutbox(storage, {
		create: async () => "created",
		send: async (item) => {
			sent.push(item.id);
			return receipt(item.id);
		},
		lookup: async () => ({ item: null }),
		isRejection: (error) => error instanceof Rejected,
		...overrides,
	});
	return { storage, outbox, sent };
}

test("损坏回执不误判为已接受，宿主中断标记可被识别", () => {
	assert.throws(() => parseMessageReceipt(null));
	assert.throws(() => parseMessageReceipt({ id: "a", delivery: "direct", status: "bad" }));
	assert.equal(parseMessageReceipt({ ...receipt("a"), uncertain: true }).uncertain, true);
});

test("先持久化完整输入与图片引用，再发请求；同文连续提交使用不同身份", async () => {
	const pending = deferred<MessageReceipt>();
	const { outbox, storage } = setup({ send: () => pending.promise });
	outbox.enqueue(input("a"));
	assert.equal(parseOutbox(storage.value)[0].state, "waiting");
	assert.deepEqual(parseOutbox(storage.value)[0].images, ["hash"]);
	assert.equal(outbox.claimEntrance("a"), true);
	assert.equal(outbox.claimEntrance("a"), false);
	assert.throws(() => outbox.enqueue(input("a")), /已经提交/);
	outbox.enqueue(input("b"));
	await tick();
	assert.deepEqual(
		outbox.getSnapshot().map((item) => item.state),
		["sending", "waiting"],
	);
	pending.resolve(receipt("a"));
	await tick();
	assert.equal(outbox.getSnapshot()[0].state, "accepted");
});

test("本地保存失败不发请求；损坏记录保留原文并阻止继续提交", async () => {
	const { storage, outbox, sent } = setup();
	storage.fail = true;
	assert.throws(() => outbox.enqueue(input("a")), /空间不足/);
	await tick();
	assert.deepEqual(sent, []);
	assert.deepEqual(outbox.getSnapshot(), []);
	storage.fail = false;
	storage.value = "{";
	const recovered = setup({}, storage).outbox;
	assert.ok(recovered.recoveryError);
	assert.throws(() => recovered.enqueue(input("b")));
	assert.equal(storage.value, "{");
	assert.throws(() => parseOutbox('[{"id":"broken"}]'));
});

test("明确拒绝保留内容；前条失败阻止后条越序，其他会话继续发送", async () => {
	const sent: string[] = [];
	const { outbox } = setup({
		send: async (item) => {
			sent.push(item.id);
			if (item.id === "a") throw new Rejected("缺少凭据");
			return receipt(item.id);
		},
	});
	outbox.enqueue(input("a"));
	outbox.enqueue(input("b"));
	outbox.enqueue(input("c", "s2"));
	await tick();
	assert.deepEqual(sent, ["a", "c"]);
	assert.equal(outbox.getSnapshot()[0].state, "failed");
	assert.equal(outbox.getSnapshot()[0].serialized, input("a").serialized);
	outbox.remove("a");
	await tick();
	assert.deepEqual(sent, ["a", "c", "b"]);
});

test("编辑恢复期间禁止重试或移除，失败保留原记录，完成后才能转入新草稿", async () => {
	const { outbox } = setup({
		send: async () => {
			throw new Rejected("发送拒绝");
		},
	});
	outbox.enqueue(input("a"));
	await tick();
	assert.equal(outbox.beginEdit("a").serialized, input("a").serialized);
	await assert.rejects(outbox.retry("a"), /恢复/);
	assert.throws(() => outbox.remove("a"));
	outbox.endEdit("a");
	assert.equal(outbox.getSnapshot()[0].state, "failed");
	outbox.beginEdit("a");
	outbox.completeEdit("a");
	assert.deepEqual(outbox.getSnapshot(), []);
});

test("响应丢失先查询回执；后端已接受时不重发", async () => {
	let writes = 0;
	const { outbox } = setup({
		send: async () => {
			writes++;
			throw new Error("响应丢失");
		},
		lookup: async (item) => ({ item: receipt(item.id) }),
	});
	outbox.enqueue(input("a"));
	await tick();
	assert.equal(outbox.getSnapshot()[0].state, "accepted");
	await outbox.retry("a");
	assert.equal(writes, 1);
});

test("查询失败或未找到回执都保留未知态；重连只查询，手动重试沿用原 ID 与内容", async () => {
	const writes: { id: string; text: string; images: string[] }[] = [];
	let lookups = 0;
	const { outbox } = setup({
		send: async (item) => {
			writes.push({ id: item.id, text: item.text, images: item.images });
			if (writes.length === 1) throw new Error("超时");
			return receipt(item.id);
		},
		lookup: async () => {
			lookups++;
			if (lookups <= 2) throw new Error("离线");
			return { item: null };
		},
	});
	outbox.enqueue(input("a"));
	await tick();
	assert.equal(outbox.getSnapshot()[0].state, "unknown");
	await outbox.checkAll();
	assert.equal(writes.length, 1);
	await Promise.all([outbox.retry("a"), outbox.retry("a"), outbox.retry("a")]);
	assert.equal(writes.length, 2);
	assert.deepEqual(writes[0], writes[1]);
});

for (const recovery of ["check", "checkAll", "retry"] as const) {
	test(`${recovery} 确认前条已接受后继续发送等待项，不重发未知请求`, async () => {
		const sent: string[] = [];
		let recovered = false;
		const { outbox } = setup({
			send: async (item) => {
				sent.push(item.id);
				if (item.id === "a") throw new Error("响应丢失");
				return receipt(item.id);
			},
			lookup: async (item) => ({ item: recovered && item.id === "a" ? receipt(item.id) : null }),
		});
		outbox.enqueue(input("a"));
		outbox.enqueue(input("b"));
		outbox.enqueue(input("c"));
		await tick();
		assert.deepEqual(sent, ["a"]);
		await outbox.checkAll();
		await tick();
		assert.deepEqual(sent, ["a"], "结果仍未知时不推进或重放");
		recovered = true;
		if (recovery === "checkAll") await outbox.checkAll();
		else await outbox[recovery]("a");
		await tick();
		assert.deepEqual(sent, ["a", "b", "c"]);
		assert.ok(outbox.getSnapshot().every((item) => item.state === "accepted"));
		await outbox.checkAll();
		await tick();
		assert.deepEqual(sent, ["a", "b", "c"], "重复核对不重复提交");
	});
}

test("实时回执先到，迟到的 HTTP 拒绝不能降级或重建气泡", async () => {
	const pending = deferred<MessageReceipt>();
	const { outbox } = setup({ send: () => pending.promise });
	outbox.enqueue(input("a"));
	await tick();
	outbox.observe("s1", [receipt("a")], []);
	assert.equal(outbox.getSnapshot()[0].state, "accepted");
	pending.reject(new Rejected("迟到拒绝"));
	await tick();
	assert.equal(outbox.getSnapshot()[0].state, "accepted");
	outbox.observe("s1", [], ["a"]);
	assert.deepEqual(outbox.getSnapshot(), []);
});

test("按消息身份承接历史和队列，相同文本及旧版本快照不影响其他发送", async () => {
	const { outbox } = setup();
	outbox.enqueue(input("a"));
	outbox.enqueue(input("b"));
	await tick();
	outbox.observe("s1", [], ["a"]);
	assert.deepEqual(
		outbox.getSnapshot().map((item) => item.id),
		["b"],
	);
	outbox.observe("s1", [], []);
	assert.equal(outbox.getSnapshot()[0].state, "accepted");
	outbox.observe("s1", [{ ...receipt("b"), delivery: "queue" }], []);
	assert.equal(outbox.getSnapshot()[0]?.state, "accepted");
	outbox.observe("s1", [{ id: "b", delivery: "queue", status: "delivering" }], []);
	assert.equal(outbox.getSnapshot()[0]?.id, "b");
	outbox.observe("s1", [{ id: "b", delivery: "queue", status: "delivered" }], []);
	assert.equal(outbox.getSnapshot()[0]?.id, "b");
	outbox.observe("s1", [], ["b"]);
	assert.deepEqual(outbox.getSnapshot(), []);
});

test("刷新恢复发送中与本地等待项，保持图片引用且不自动重放、不重播动效", async () => {
	const pending = deferred<MessageReceipt>();
	const original = setup({ send: () => pending.promise });
	original.outbox.enqueue(input("a"));
	original.outbox.enqueue(input("b"));
	await tick();
	const recovered = setup({}, original.storage);
	assert.deepEqual(
		recovered.outbox.getSnapshot().map((item) => item.state),
		["unknown", "unknown"],
	);
	assert.equal(recovered.outbox.claimEntrance("a"), false);
	await recovered.outbox.checkAll();
	assert.deepEqual(recovered.sent, []);
	assert.deepEqual(parseOutbox(original.storage.getItem(OUTBOX_KEY))[0].images, ["hash"]);
	pending.resolve(receipt("a"));
	await tick();
});

test("存储保留等待态时恢复仍按结果未知处理，后续拒绝不能覆盖原请求", async () => {
	const storage = new MemoryStorage();
	storage.value = JSON.stringify([
		{ ...input("a"), fromHome: false, createdAt: Date.now(), state: "waiting", attempted: false },
	]);
	const { outbox } = setup(
		{
			send: async () => {
				throw new Rejected("拒绝重试");
			},
		},
		storage,
	);
	await outbox.retry("a");
	assert.equal(outbox.getSnapshot()[0].state, "unknown");
});

test("首页创建响应丢失后查询原创建请求，复用会话，只重试尚未接受的首条消息", async () => {
	const storage = new MemoryStorage();
	let creates = 0;
	let sends = 0;
	const { outbox } = setup(
		{
			create: async () => {
				creates++;
				throw new Error("创建响应丢失");
			},
			lookup: async () => ({ sessionId: "same-session", item: null }),
			send: async (item) => {
				sends++;
				assert.equal(item.sessionId, "same-session");
				return receipt(item.id);
			},
		},
		storage,
	);
	outbox.enqueue({ ...input("home-a"), sessionId: undefined });
	await tick();
	assert.equal(outbox.getSnapshot()[0].sessionId, "same-session");
	await outbox.retry("home-a");
	assert.equal(creates, 1);
	assert.equal(sends, 1);
	assert.equal(parseOutbox(storage.value)[0].sessionId, "same-session");
});

test("首页创建成功后发送失败，重试不再次创建；已接受后本地状态写入失败也不重发", async () => {
	let creates = 0;
	let sends = 0;
	const storage = new MemoryStorage();
	const { outbox } = setup(
		{
			create: async () => {
				creates++;
				return "created";
			},
			send: async (item) => {
				sends++;
				if (sends === 1) throw new Rejected("拒绝发送");
				storage.fail = true;
				return receipt(item.id);
			},
		},
		storage,
	);
	outbox.enqueue({ ...input("home-a"), sessionId: undefined });
	await tick();
	await outbox.retry("home-a");
	assert.equal(outbox.getSnapshot()[0].state, "accepted");
	await outbox.retry("home-a");
	assert.equal(creates, 1);
	assert.equal(sends, 2);
});

test("已有不确定请求后，重试的明确拒绝不能证明原请求失败", async () => {
	let sends = 0;
	const { outbox } = setup({
		send: async () => {
			sends++;
			if (sends === 1) throw new Error("响应丢失");
			throw new Rejected("凭据已经失效");
		},
	});
	outbox.enqueue(input("a"));
	await tick();
	await outbox.retry("a");
	assert.equal(outbox.getSnapshot()[0].state, "unknown");
	assert.equal(outbox.getSnapshot()[0].uncertain, true);
});

test("首页创建会话后与会话页共用发送顺序，不让后续消息越过首条请求", async () => {
	const pending = deferred<MessageReceipt>();
	const sent: string[] = [];
	const { outbox } = setup({
		create: async () => "s1",
		send: async (item) => {
			sent.push(item.id);
			return item.id === "first" ? pending.promise : receipt(item.id);
		},
	});
	outbox.enqueue({ ...input("first"), sessionId: undefined });
	await tick();
	outbox.enqueue(input("next", "s1"));
	await tick();
	assert.deepEqual(sent, ["first"]);
	pending.resolve(receipt("first"));
	await tick();
	assert.deepEqual(sent, ["first", "next"]);
});

test("verifyWritable 按完整记录长度校验存储配额并在正常探测后不残留脏记录", () => {
	const { storage, outbox } = setup();
	const sample = {
		id: "11111111-2222-4333-8444-555555555555",
		sessionId: "44444444-4444-4444-8444-444444444401",
		text: "重发内容",
		serialized: "重发内容",
		images: ["h1"],
	};
	outbox.verifyWritable(sample);
	assert.equal(outbox.getSnapshot().length, 0);
	assert.deepEqual(parseOutbox(storage.value), []);

	// 严格配额：容不下完整字段记录（含 UUID、sessionId、时间戳）时预检必须直接拒绝。
	const exactBytes = JSON.stringify([
		{
			...sample,
			fromHome: false,
			createdAt: Date.now(),
			state: "waiting",
			attempted: false,
		},
	]).length;
	const tightStorage = {
		value: null as string | null,
		getItem: () => tightStorage.value,
		setItem: (_key: string, value: string) => {
			if (value.length >= exactBytes) throw new Error("空间不足");
			tightStorage.value = value;
		},
	};
	const tightOutbox = new MessageOutbox(tightStorage, {
		create: async () => "s1",
		send: async (item) => receipt(item.id),
		lookup: async () => ({ item: null }),
		isRejection: () => false,
	});
	assert.throws(() => tightOutbox.verifyWritable(sample), /空间不足/);

	storage.fail = true;
	assert.throws(() => outbox.verifyWritable(sample), /空间不足/);

	storage.fail = false;
	storage.value = "{broken";
	const corrupted = setup({}, storage).outbox;
	assert.throws(() => corrupted.verifyWritable());
	assert.equal(storage.value, "{broken");
});

test("统一终态生命周期回调覆盖首次成功、查询确认、手动移除与转编辑转移（B06）", async () => {
	const terminal: Array<{ id: string; reason: string }> = [];
	const storage = new MemoryStorage();
	let lookupHit = false;
	const outbox = new MessageOutbox(
		storage,
		{
			create: async () => "s1",
			send: async (item) => {
				if (item.id === "lost") throw new Error("响应丢失");
				if (item.id === "fail-rm" || item.id === "fail-edit") throw new Rejected("拒绝");
				return receipt(item.id);
			},
			lookup: async (item) => ({ item: lookupHit && item.id === "lost" ? receipt(item.id) : null }),
			isRejection: (error) => error instanceof Rejected,
		},
		undefined,
		(item, reason) => terminal.push({ id: item.id, reason }),
	);

	outbox.enqueue(input("ok-first"));
	await tick();
	outbox.enqueue(input("lost", "s2"));
	await tick();
	lookupHit = true;
	await outbox.check("lost");

	outbox.enqueue(input("fail-rm", "s3"));
	await tick();
	outbox.remove("fail-rm");

	outbox.enqueue(input("fail-edit", "s4"));
	await tick();
	outbox.beginEdit("fail-edit");
	outbox.completeEdit("fail-edit");

	assert.deepEqual(terminal, [
		{ id: "ok-first", reason: "accepted" },
		{ id: "lost", reason: "accepted" },
		{ id: "fail-rm", reason: "removed" },
		{ id: "fail-edit", reason: "edited" },
	]);
});

test("isWaitingItemBlocked 仅在同会话存在更早未接受记录时返回 true，新首条不闪现等待态", () => {
	const mk = (id: string, state: "waiting" | "sending" | "failed" | "accepted", sessionId = "s1") => ({
		...input(id, sessionId),
		fromHome: false,
		createdAt: 1,
		state,
		attempted: state !== "waiting",
	});
	const solo = mk("a", "waiting");
	assert.equal(isWaitingItemBlocked(solo, [solo]), false);

	const acceptedOlder = mk("a", "accepted");
	const waitingNext = mk("b", "waiting");
	assert.equal(isWaitingItemBlocked(waitingNext, [acceptedOlder, waitingNext]), false);

	const failedOther = mk("x", "failed", "s2");
	assert.equal(isWaitingItemBlocked(waitingNext, [failedOther, waitingNext]), false);

	const failedSame = mk("a", "failed", "s1");
	assert.equal(isWaitingItemBlocked(waitingNext, [failedSame, waitingNext]), true);

	const sendingSame = mk("a", "sending", "s1");
	assert.equal(isWaitingItemBlocked(waitingNext, [sendingSame, waitingNext]), true);
});

test("507 空间不足标记为可编辑的 storageFull 失败态；确认快照可清理切分支后遗留的已接受气泡", async () => {
	class StorageFull extends Error {}
	const { outbox, storage } = setup({
		send: async () => {
			throw new StorageFull("本地磁盘空间不足，请清理后重试。");
		},
		isStorageFull: (error) => error instanceof StorageFull,
	});
	outbox.enqueue(input("full-1"));
	await tick();
	const snap = outbox.getSnapshot()[0];
	assert.equal(snap.state, "failed");
	assert.equal(snap.storageFull, true);
	assert.equal(parseOutbox(storage.value)[0].storageFull, true);
	assert.equal(outbox.beginEdit("full-1").serialized, input("full-1").serialized);
	outbox.completeEdit("full-1");
	assert.deepEqual(outbox.getSnapshot(), []);

	// 确认快照（confirmedSnapshot: true）不含该回执时，清理切分支后不再存在的 accepted 气泡
	const { outbox: outbox2 } = setup();
	outbox2.enqueue(input("ghost-1"));
	await tick();
	assert.equal(outbox2.getSnapshot()[0]?.state, "accepted");
	// 非确认快照不清理
	outbox2.observe("s1", [], []);
	assert.equal(outbox2.getSnapshot().length, 1);
	// 确认快照且回执已不在服务端待投递集合 -> 清理
	outbox2.observe("s1", [], [], { confirmedSnapshot: true });
	assert.deepEqual(outbox2.getSnapshot(), []);
});
