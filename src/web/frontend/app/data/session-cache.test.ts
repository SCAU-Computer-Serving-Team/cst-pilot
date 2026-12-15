import assert from "node:assert/strict";
import { test } from "node:test";
import { recentSessionIds, SessionDetailCache, StaleSessionDetailError } from "./session-cache.ts";
import { applyRetryLifecycleEvent } from "./session-stream.ts";
import type { SessionDetail, SessionRow } from "./web-state.ts";

const detail = (id: string): SessionDetail => ({
	id,
	entries: [],
	messages: [],
	running: false,
	queue: { version: 0, paused: false, items: [] },
	ui: [],
});
const deferred = <T>() => {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => {
		resolve = done;
	});
	return { promise, resolve };
};

const flushMicrotasks = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

test("预载按更新时间取最新十项，跨月记录仍参与，去重且不改变列表顺序", () => {
	const now = Date.UTC(2026, 9, 27, 12);
	const rows: SessionRow[] = Array.from({ length: 14 }, (_, i) => ({
		id: String(i),
		title: String(i),
		running: false,
		updatedAt: new Date(now - (31 + i) * 86400000).toISOString(),
	})).reverse();
	rows.push(
		{ id: "invalid", title: "", running: false, updatedAt: "bad" },
		{ id: "missing", title: "", running: false },
		rows[13],
	);
	const original = [...rows];
	assert.deepEqual(
		recentSessionIds(rows),
		Array.from({ length: 10 }, (_, i) => String(i)),
	);
	assert.deepEqual(rows, original);
	assert.deepEqual(recentSessionIds(rows.slice(14, 16)), ["invalid", "missing"]);
	assert.deepEqual(recentSessionIds([]), []);
});

test("后台预载串行执行且按 paceMs 节流，切页复用在途请求，单项失败不阻断后续队列", async () => {
	const requests = new Map<string, ReturnType<typeof deferred<SessionDetail>>>();
	const flags: boolean[] = [];
	const sleepCalls: number[] = [];
	let active = 0;
	let peak = 0;
	const cache = new SessionDetailCache(
		async (id, options) => {
			active++;
			peak = Math.max(peak, active);
			flags.push(Boolean(options?.background));
			const task = deferred<SessionDetail>();
			requests.set(id, task);
			try {
				return await task.promise;
			} finally {
				active--;
			}
		},
		{
			capacity: 20,
			paceMs: 20,
			sleep: async (ms) => {
				sleepCalls.push(ms);
			},
		},
	);
	const ids = ["s0", "s1", "s2"];
	const work = cache.preload(ids);
	await flushMicrotasks();
	assert.equal(requests.size, 1, "串行预载一次仅发起一项请求");
	assert.ok(requests.has("s0"));
	const foreground = cache.load("s0");
	assert.equal(requests.size, 1, "点击切入复用在途预载请求");
	requests.get("s0")!.resolve(detail("s0"));
	assert.equal((await foreground).id, "s0");
	await flushMicrotasks();
	assert.equal(requests.size, 2, "第一项完成后推进第二项");
	assert.ok(requests.has("s1"));
	requests.get("s1")!.resolve(detail("s1"));
	await flushMicrotasks();
	assert.equal(requests.size, 3);
	requests.get("s2")!.resolve(detail("s2"));
	await work;
	assert.equal(peak, 1, "后台预载峰值并发保持为 1");
	assert.deepEqual(flags, [true, true, true]);
	assert.deepEqual(sleepCalls, [20, 20], "相邻两项预载间插入 20ms 间隔");
	assert.equal(cache.peek("s0")?.id, "s0");
	assert.equal(await cache.load("s0"), cache.peek("s0"));

	const failing = new SessionDetailCache(async (id) => {
		if (id === "bad") throw new Error("broken");
		return detail(id);
	});
	await failing.preload(["bad", "one", "ok"]);
	assert.equal(failing.peek("ok")?.id, "ok");
});

test("前台请求活跃时后台预载主动让路，空闲后恢复，且悬停预取优先插队到队列首位", async () => {
	const requests = new Map<string, ReturnType<typeof deferred<SessionDetail>>>();
	const fetchOrder: string[] = [];
	let externalBusy = true;
	const idleGate = deferred<void>();
	const cache = new SessionDetailCache(
		async (id) => {
			fetchOrder.push(id);
			const task = deferred<SessionDetail>();
			requests.set(id, task);
			return await task.promise;
		},
		{
			capacity: 20,
			paceMs: 0,
			isForegroundBusy: () => externalBusy,
			waitForForegroundIdle: () => idleGate.promise,
		},
	);

	const work = cache.preload(["s0", "s1", "s2"]);
	await flushMicrotasks();
	assert.equal(fetchOrder.length, 0, "前台繁忙期间不启动任何后台预载");

	externalBusy = false;
	idleGate.resolve();
	await flushMicrotasks();
	assert.deepEqual(fetchOrder, ["s0"]);

	// s0 仍在途时发起前台点击 s9 与悬停预取 s2：s9 立即执行，s2 排到 s1 前面，且后台在 s9 完成前不继续。
	const fg = cache.load("s9");
	const pref = cache.prefetch("s2");
	await flushMicrotasks();
	assert.deepEqual(fetchOrder, ["s0", "s9"]);

	requests.get("s0")!.resolve(detail("s0"));
	await flushMicrotasks();
	assert.deepEqual(fetchOrder, ["s0", "s9"], "前台 s9 未完成前，后台队列暂停让路");

	requests.get("s9")!.resolve(detail("s9"));
	assert.equal((await fg).id, "s9");
	await flushMicrotasks();
	assert.deepEqual(fetchOrder, ["s0", "s9", "s2"], "前台空闲后优先拉取悬停插队的 s2");

	requests.get("s2")!.resolve(detail("s2"));
	await flushMicrotasks();
	assert.deepEqual(fetchOrder, ["s0", "s9", "s2", "s1"]);
	requests.get("s1")!.resolve(detail("s1"));
	await Promise.all([work, pref]);
	assert.equal(cache.isFresh("s2"), true);
});

test("列表同步检测到 updatedAt 或 running 变更时标脏但不清旧缓存，随后可后台刷新", async () => {
	let version = 0;
	const cache = new SessionDetailCache(async (id) => ({
		...detail(id),
		running: false,
		queue: { version: ++version, paused: false, items: [] },
	}));
	cache.reconcile([{ id: "a", title: "A", updatedAt: "2026-12-14T10:00:00Z", running: false }]);
	await cache.preload(["a"]);
	assert.equal(cache.isFresh("a"), true);
	assert.equal(cache.peek("a")?.queue.version, 1);

	// 列表元数据未变：保持新鲜。
	cache.reconcile([{ id: "a", title: "A", updatedAt: "2026-12-14T10:00:00Z", running: false }]);
	assert.equal(cache.isFresh("a"), true);

	// 列表更新时间推进：旧缓存仍可供 0ms 首屏 peek，但 isFresh 变为 false。
	cache.reconcile([{ id: "a", title: "A", updatedAt: "2026-12-14T10:05:00Z", running: false }]);
	assert.equal(cache.peek("a")?.queue.version, 1);
	assert.equal(cache.isFresh("a"), false);

	await cache.preload(["a"]);
	assert.equal(cache.isFresh("a"), true);
	assert.equal(cache.peek("a")?.queue.version, 2);
});

test("删除淘汰缓存，过期在途结果不得复活；较新的事件更新优先于旧 GET", async () => {
	const task = deferred<SessionDetail>();
	const cache = new SessionDetailCache(() => task.promise);
	const pending = cache.load("a");
	cache.remove("a");
	task.resolve(detail("a"));
	await assert.rejects(pending, StaleSessionDetailError);
	assert.equal(cache.peek("a"), undefined);
	const task2 = deferred<SessionDetail>();
	const latest = new SessionDetailCache(() => task2.promise);
	const old = latest.load("a");
	const fresh = { ...detail("a"), running: true };
	latest.put(fresh);
	task2.resolve(detail("a"));
	assert.equal(await old, fresh);
	assert.equal(latest.peek("a"), fresh);
});

test("事件更新使在途快照过期时，后续强制刷新重新读取完成态", async () => {
	const first = deferred<SessionDetail>();
	let reads = 0;
	const cache = new SessionDetailCache(async () => (++reads === 1 ? first.promise : detail("a")));
	const old = cache.load("a");
	cache.put({ ...detail("a"), running: true });
	const refresh = cache.load("a", true);
	first.resolve(detail("a"));
	await old;
	assert.equal((await refresh).running, false);
	assert.equal(reads, 2);
});

test("自动重试收尾优先于旧快照，切会话再打开时不会恢复倒计时", async () => {
	const task = deferred<SessionDetail>();
	const cache = new SessionDetailCache(() => task.promise);
	const initial = detail("a");
	const apply = (event: Parameters<typeof applyRetryLifecycleEvent>[1]) => {
		const next = applyRetryLifecycleEvent(cache.peek("a") ?? initial, event, 1234);
		cache.put(next);
		return next;
	};
	assert.equal(apply({ type: "agent_end", willRetry: true }).running, true);
	const waiting = apply({ type: "auto_retry_start", attempt: 2, delayMs: 4000 });
	assert.equal(waiting.autoRetry?.scheduledAt, 1234);
	assert.equal(waiting.autoRetry?.inFlight, false);
	const snapshot = cache.load("a", true);
	assert.equal(apply({ type: "agent_start" }).autoRetry?.inFlight, true);
	assert.equal(apply({ type: "auto_retry_end" }).autoRetry, null);
	const settled = apply({ type: "agent_settled" });
	assert.equal(settled.running, false);
	cache.put(detail("b"));
	task.resolve(waiting);
	assert.equal(await snapshot, settled);
	assert.equal(cache.peek("a")?.autoRetry, null);
});

test("缓存有容量上限，按最近读取淘汰，不保存在浏览器持久存储", () => {
	const cache = new SessionDetailCache(async (id) => detail(id), 2);
	cache.put(detail("a"));
	cache.put(detail("b"));
	cache.peek("a");
	cache.put(detail("c"));
	assert.equal(cache.peek("b"), undefined);
	assert.equal(cache.peek("a")?.id, "a");
});

test("在途预载遇到更新签名，不得将旧响应标成新鲜", async () => {
	const old = deferred<SessionDetail>();
	let reads = 0;
	const cache = new SessionDetailCache(async () =>
		++reads === 1 ? old.promise : { ...detail("s"), ui: [{ requestId: "new", kind: "confirm", title: "新" }] },
	);
	cache.reconcile([{ id: "s", title: "旧", updatedAt: "old", running: false }]);
	const warm = cache.prefetch("s");
	await flushMicrotasks();
	cache.reconcile([{ id: "s", title: "新", updatedAt: "new", running: false }]);
	const clicked = cache.load("s", true);
	old.resolve(detail("s"));
	await warm;
	assert.equal((await clicked).ui[0]?.requestId, "new");
	assert.equal(reads, 2);
	assert.equal(cache.isFresh("s"), true);
});

test("切分支可以定向标脏，旧列表也不能取消新建会话的详情读取", async () => {
	const first = deferred<SessionDetail>();
	const cache = new SessionDetailCache(() => first.promise);
	const newLoad = cache.load("new");
	cache.reconcile([{ id: "old", title: "旧", running: false }]);
	first.resolve(detail("new"));
	assert.equal(await newLoad, cache.peek("new"));
	cache.markStale("new");
	assert.equal(cache.isFresh("new"), false);
	assert.equal(cache.peek("new")?.id, "new");
});

test("后台请求发出前重新检查让路条件", async () => {
	let busy = false;
	let calls = 0;
	const idle = deferred<void>();
	const cache = new SessionDetailCache(
		async (id) => {
			assert.equal(busy, false);
			calls++;
			return detail(id);
		},
		{ isForegroundBusy: () => busy, waitForForegroundIdle: () => idle.promise },
	);
	queueMicrotask(() => {
		busy = true;
	});
	const warm = cache.prefetch("s");
	await flushMicrotasks();
	assert.equal(calls, 0);
	busy = false;
	idle.resolve();
	await warm;
	assert.equal(calls, 1);
});

test("patch 不打断在途全量读取，且 AbortSignal 中止后释放前台计数", async () => {
	const req = deferred<SessionDetail>();
	let reads = 0;
	const cache = new SessionDetailCache(async () => {
		reads++;
		return req.promise;
	});
	const loading = cache.load("s1", true);
	cache.patch({ ...detail("s1"), running: true });
	assert.equal(cache.peek("s1")?.running, true);
	assert.equal(cache.isFresh("s1"), false);
	req.resolve({ ...detail("s1"), running: false });
	const resolved = await loading;
	assert.equal(resolved.running, false);
	assert.equal(reads, 1, "live patch 不得触发全量读取重试循环");
	assert.equal(cache.isFresh("s1"), true);

	// AbortSignal 中止前台 load 后，不得阻断后续后台预载（前台计数正确归零）。
	const hung = deferred<SessionDetail>();
	const fetched: string[] = [];
	const cache2 = new SessionDetailCache(async (id) => {
		fetched.push(id);
		if (id === "aborted") return hung.promise;
		return detail(id);
	});
	const ac = new AbortController();
	const p = cache2.load("aborted", true, { signal: ac.signal });
	ac.abort();
	hung.resolve(detail("aborted"));
	await assert.rejects(p, StaleSessionDetailError);
	await cache2.preload(["bg"]);
	assert.ok(fetched.includes("bg"), "前台中止后后台预载仍能继续");
});
