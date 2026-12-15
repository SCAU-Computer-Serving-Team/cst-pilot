import assert from "node:assert/strict";
import { test } from "node:test";
import { ApiFailure } from "./api.ts";
import { SessionDetailCache } from "./session-cache.ts";
import { SessionDetailSync } from "./session-detail-sync.ts";
import { STREAM_STALE_MS, StreamHealth } from "./stream-health.ts";
import type { SessionDetail } from "./web-state.ts";

const snapshot = (version: number): SessionDetail => ({
	id: "s1",
	entries: [],
	messages: [],
	running: false,
	queue: { version, paused: version === 1, items: [] },
	ui: [],
});
const turn = () => new Promise<void>((resolve) => setImmediate(resolve));

function setup() {
	const requests: {
		signal: AbortSignal;
		resolve: (snapshot: SessionDetail) => void;
		reject: (cause: Error) => void;
	}[] = [];
	const cache = new SessionDetailCache((_id, options) => {
		assert.ok(options?.signal);
		const { signal } = options;
		return new Promise<SessionDetail>((resolve, reject) => requests.push({ signal, resolve, reject }));
	});
	cache.put(snapshot(1));
	const applied: SessionDetail[] = [];
	const errors: unknown[] = [];
	let synchronized = false;
	const sync = new SessionDetailSync({
		load: (signal) => cache.load("s1", true, { signal }),
		apply: (state) => applied.push(state),
		invalidateCache: () => cache.markStale("s1", true),
		setSynchronized: (ready) => {
			if (ready) assert.ok(applied.length > 0, "先应用快照再解锁");
			synchronized = ready;
		},
		reportError: (cause) => errors.push(cause),
	});
	return { sync, cache, requests, applied, errors, isSynchronized: () => synchronized };
}

test("心跳超时后旧详情 GET 和握手前的 GET 都不能确认新连接", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { sync, requests, applied, isSynchronized } = setup();
	let reconnects = 0;
	const health = new StreamHealth(
		() => {
			sync.disconnect();
			reconnects++;
		},
		{ setTimeout, clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>) },
	);
	t.after(() => {
		health.stop();
		sync.dispose();
	});

	sync.open();
	health.pulse();
	requests[0]!.resolve(snapshot(1));
	await turn();
	assert.equal(isSynchronized(), true);

	const ongoing = sync.refresh();
	t.mock.timers.tick(STREAM_STALE_MS);
	assert.equal(reconnects, 1);
	assert.equal(isSynchronized(), false);
	assert.equal(requests[1]?.signal.aborted, true);

	const beforeOpen = sync.refresh();
	requests[2]!.resolve(snapshot(2));
	await beforeOpen;
	assert.equal(isSynchronized(), false, "重连期间手动读取也不能解锁");

	sync.open();
	assert.equal(requests.length, 4);
	requests[1]!.resolve(snapshot(1));
	await ongoing;
	assert.equal(isSynchronized(), false, "旧连接的快照不能确认新订阅");
	requests[3]!.resolve(snapshot(3));
	await turn();
	assert.equal(isSynchronized(), true);
	assert.deepEqual(
		applied.map((state) => state.queue.version),
		[1, 2, 3],
	);
});

test("同会话的队列 SSE 1 → 2 时保留新版本，流重置可以接收更低的新基线", async (t) => {
	const { sync, requests, cache, applied, isSynchronized } = setup();
	t.after(() => sync.dispose());

	sync.open();
	assert.equal(cache.peek("s1")?.queue.version, 1);
	assert.equal(cache.applyQueue("s1", snapshot(2).queue), true);
	assert.equal(cache.peek("s1")?.queue.version, 2);
	requests[0]!.resolve(snapshot(1));
	await turn();
	assert.equal(isSynchronized(), true);
	assert.equal(applied.at(-1)?.queue.version, 2, "迟到 GET 版本 1 不能盖过已到达的 SSE 版本 2");
	assert.equal(applied.at(-1)?.queue.paused, false);
	assert.equal(cache.applyQueue("s1", snapshot(1).queue), false);

	const priorEpoch = sync.refresh();
	cache.resetQueue("s1");
	sync.invalidate();
	const newEpoch = sync.refresh();
	requests[1]!.resolve(snapshot(9));
	requests[2]!.resolve(snapshot(0));
	await Promise.all([priorEpoch, newEpoch]);
	assert.equal(isSynchronized(), true);
	assert.equal(applied.at(-1)?.queue.version, 0);
	assert.equal(cache.peek("s1")?.queue.version, 0);
});

test("缓存会话订阅后读取失败会报告错误并按退避恢复", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { sync, requests, cache, errors, isSynchronized } = setup();
	t.after(() => sync.dispose());
	assert.equal(cache.isFresh("s1"), true);
	sync.open();
	const networkError = new TypeError("network down");
	requests[0]!.reject(networkError);
	await turn();
	assert.deepEqual(errors, [networkError]);
	assert.equal(isSynchronized(), false);
	assert.equal(cache.peek("s1")?.id, "s1");
	t.mock.timers.tick(499);
	assert.equal(requests.length, 1);
	t.mock.timers.tick(1);
	assert.equal(requests.length, 2);
	requests[1]!.resolve(snapshot(2));
	await turn();
	assert.equal(isSynchronized(), true);
});

test("订阅快照最多自动重试三次，之后可手动恢复；断流取消旧代次的重试", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { sync, requests, errors, isSynchronized } = setup();
	t.after(() => sync.dispose());
	sync.open();
	const transientError = new ApiFailure("不可用", 503);
	requests[0]!.reject(transientError);
	await turn();
	sync.disconnect();
	t.mock.timers.tick(500);
	assert.equal(requests.length, 1);

	sync.open();
	for (const [offset, delay] of [500, 1_000, 2_000].entries()) {
		requests[offset + 1]!.reject(transientError);
		await turn();
		t.mock.timers.tick(delay);
	}
	requests[4]!.reject(transientError);
	await turn();
	t.mock.timers.tick(60_000);
	assert.equal(requests.length, 5);
	assert.equal(errors.at(-1), transientError);
	assert.equal(isSynchronized(), false);

	const manual = sync.refresh();
	requests[5]!.resolve(snapshot(2));
	await manual;
	assert.equal(isSynchronized(), true);
});
