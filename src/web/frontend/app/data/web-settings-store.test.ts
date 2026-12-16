import assert from "node:assert/strict";
import { test } from "node:test";
import { createWebSettingsStore, type WebSettingsEventHandler, type WebSettingsSnapshot } from "./web-settings-core.ts";

const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

test("共享设置存储合并多订阅请求，仅挂一条全局监听，忽略首次 open 并在断连重连或变更时刷新", async () => {
	let fetchCount = 0;
	let streamSubscribes = 0;
	let streamUnsubscribes = 0;
	let streamHandler: WebSettingsEventHandler | null = null;
	let response: { theme?: string; keyboardFocusStyle?: string } = { theme: "dark", keyboardFocusStyle: "rail" };
	const applied: WebSettingsSnapshot[] = [];

	const store = createWebSettingsStore({
		fetchSettings: async () => {
			fetchCount++;
			return { ...response };
		},
		subscribeEvents: (handler) => {
			streamSubscribes++;
			streamHandler = handler;
			return () => {
				streamUnsubscribes++;
				streamHandler = null;
			};
		},
		readInitial: () => ({ theme: "light", keyboardFocusStyle: "brackets" }),
		applyToDom: (snapshot) => applied.push(snapshot),
	});

	const seenA: WebSettingsSnapshot[] = [];
	const seenB: WebSettingsSnapshot[] = [];
	const unsubA = store.subscribe((next) => seenA.push(next));
	const unsubB = store.subscribe((next) => seenB.push(next));
	const unsubC = store.subscribe(() => undefined);

	await Promise.resolve();
	assert.equal(fetchCount, 1, "多处并发订阅只发起一次 /api/settings");
	assert.equal(streamSubscribes, 1, "全页只注册一条全局事件流监听");
	await flush();

	assert.deepEqual(store.getSnapshot(), { theme: "dark", keyboardFocusStyle: "rail" });
	assert.equal(seenA.length, 1);
	assert.equal(seenB.length, 1);
	assert.equal(applied.at(-1)?.theme, "dark");

	// 首次 SSE open 不触发重复 GET。
	streamHandler!("open", undefined);
	await flush();
	assert.equal(fetchCount, 1);

	// 收到 settings_changed 触发一次刷新。
	response = { theme: "light", keyboardFocusStyle: "brackets" };
	streamHandler!("state", { data: JSON.stringify({ type: "settings_changed", scope: "web" }) } as MessageEvent);
	await flush();
	assert.equal(fetchCount, 2);
	assert.deepEqual(store.getSnapshot(), { theme: "light", keyboardFocusStyle: "brackets" });

	// 断连 error 后再次 open 必须触发重连同步。
	response = { theme: "system", keyboardFocusStyle: "rail" };
	streamHandler!("error", undefined);
	streamHandler!("open", undefined);
	await flush();
	assert.equal(fetchCount, 3);
	assert.deepEqual(store.getSnapshot(), { theme: "system", keyboardFocusStyle: "rail" });

	// 全部退订后释放唯一全局监听。
	unsubA();
	unsubB();
	assert.equal(streamUnsubscribes, 0);
	unsubC();
	assert.equal(streamUnsubscribes, 1);
});

test("本地乐观更新优先于滞后的在途 GET 响应", async () => {
	let resolveFetch!: (value: { theme?: string; keyboardFocusStyle?: string }) => void;
	const store = createWebSettingsStore({
		fetchSettings: () =>
			new Promise((resolve) => {
				resolveFetch = resolve;
			}),
		subscribeEvents: () => () => undefined,
		readInitial: () => ({ theme: "light", keyboardFocusStyle: "brackets" }),
	});

	const unsub = store.subscribe(() => undefined);
	await Promise.resolve();
	store.update({ theme: "dark", keyboardFocusStyle: "rail" });
	resolveFetch({ theme: "light", keyboardFocusStyle: "brackets" });
	await Promise.resolve();
	await Promise.resolve();

	assert.deepEqual(store.getSnapshot(), { theme: "dark", keyboardFocusStyle: "rail" });
	unsub();
});

test("在途旧设置响应丢弃，尾随读取覆盖期间所有设置变更", async () => {
	const requests: Array<(value: { theme: string }) => void> = [];
	let event!: WebSettingsEventHandler;
	const store = createWebSettingsStore({
		fetchSettings: () => new Promise((resolve) => requests.push(resolve)),
		subscribeEvents: (handler) => {
			event = handler;
			return () => {};
		},
	});
	const off = store.subscribe(() => {});
	await flush();
	event("state", new MessageEvent("state", { data: '{"type":"settings_changed"}' }));
	event("reset", undefined);
	requests[0]!({ theme: "light" });
	await flush();
	assert.equal(requests.length, 2);
	requests[1]!({ theme: "dark" });
	await flush();
	assert.equal(store.getSnapshot().theme, "dark");
	off();
});

test("首次 GET 在 SSE 就绪后失败时自动补读", async () => {
	let fail!: (reason: Error) => void;
	let handler!: WebSettingsEventHandler;
	let calls = 0;
	const store = createWebSettingsStore({
		fetchSettings: () =>
			++calls === 1
				? new Promise((_, reject) => {
						fail = reject;
					})
				: Promise.resolve({ theme: "dark" }),
		subscribeEvents: (value) => {
			handler = value;
			return () => {};
		},
	});
	const off = store.subscribe(() => {});
	await flush();
	handler("open", undefined);
	fail(new Error("transient"));
	await flush();
	assert.equal(calls, 2);
	assert.equal(store.getSnapshot().theme, "dark");
	off();
});
