import assert from "node:assert/strict";
import { test } from "node:test";
import {
	type EventSourceLike,
	EventStreamCoordinator,
	type PortLike,
	parseVectorCursor,
	type WorkerOutgoingMessage,
} from "./event-stream-worker.ts";

class FakeEventSource implements EventSourceLike {
	readonly url: string;
	onopen: ((event: Event) => void) | null = null;
	onerror: ((event: Event) => void) | null = null;
	closed = false;
	readyState = 0;
	private readonly listeners = new Map<string, Set<(event: Event) => void>>();

	constructor(url: string) {
		this.url = url;
	}

	addEventListener(type: string, listener: (event: Event) => void): void {
		let set = this.listeners.get(type);
		if (!set) {
			set = new Set();
			this.listeners.set(type, set);
		}
		set.add(listener);
	}

	close(): void {
		this.closed = true;
		this.readyState = 2;
	}

	emit(type: string, data: unknown, lastEventId = ""): void {
		const evt = new MessageEvent(type, {
			data: typeof data === "string" ? data : JSON.stringify(data),
			lastEventId,
		});
		for (const listener of this.listeners.get(type) ?? []) {
			listener(evt);
		}
	}
}

function createFakePort() {
	const messages: WorkerOutgoingMessage[] = [];
	const port: PortLike = {
		postMessage(msg) {
			messages.push(msg);
		},
	};
	return { port, messages };
}

test("parseVectorCursor 提取多源向量游标", () => {
	const map = parseVectorCursor("global:e0:12,s1:e1:5,s2:e2:99");
	assert.equal(map.get("global"), "e0:12");
	assert.equal(map.get("s1"), "e1:5");
	assert.equal(map.get("s2"), "e2:99");
});

test("只读能力协商：失败后退避重试，先建 SSE 待 stream_ready 后再发 PUT", async () => {
	const sources: FakeEventSource[] = [];
	const requests: { url: string; method: string; body?: unknown }[] = [];
	let stateCalls = 0;
	const stateResponse = () => {
		stateCalls++;
		if (stateCalls === 1) return new Response(null, { status: 503 });
		return Response.json({ stage: "ready", channelMode: "web_active", multiplexStream: true, sessions: [] });
	};

	const muxCoordinator = new EventStreamCoordinator({
		debounceMs: 0,
		initialBackoffMs: 15,
		maxBackoffMs: 50,
		createEventSource: (url) => {
			const s = new FakeEventSource(url);
			sources.push(s);
			return s;
		},
		fetchImpl: async (input, init) => {
			const url = String(input);
			const method = init?.method ?? "GET";
			const body = init?.body ? JSON.parse(String(init.body)) : undefined;
			requests.push({ url, method, body });
			if (url === "/api/events/capabilities") return stateResponse();
			return new Response(JSON.stringify({ subscribedSessions: body?.sessions ?? [] }), { status: 200 });
		},
	});

	const { port, messages } = createFakePort();
	muxCoordinator.updatePort(port, true, ["s1"]);
	await new Promise((r) => setTimeout(r, 5));
	assert.equal(muxCoordinator.currentMode, "unprobed", "503 后等待重试");
	assert.equal(sources.length, 0, "探测成功前不连接事件流");
	await new Promise((r) => setTimeout(r, 30));
	assert.equal(muxCoordinator.currentMode, "multiplex");
	assert.equal(sources.length, 1);
	assert.equal(requests.filter((r) => r.method === "PUT").length, 0, "收到 stream_ready 前不发送首次 PUT");
	sources[0]!.onopen?.(new Event("open"));
	assert.equal(
		messages.some((message) => message.type === "session" && message.name === "open"),
		false,
	);

	sources[0]!.emit("state", { type: "stream_ready", subscribedSessions: [] }, "global:e0:1");
	await new Promise((r) => setTimeout(r, 10));
	const puts = requests.filter((r) => r.method === "PUT");
	assert.equal(puts.length, 1);
	assert.deepEqual(puts[0]!.body, { sessions: ["s1"], lastEventIds: {} });
	assert.equal(messages.filter((message) => message.type === "session" && message.name === "open").length, 1);
	const late = createFakePort();
	muxCoordinator.updatePort(late.port, false, ["s1"]);
	assert.ok(late.messages.some((message) => message.type === "session" && message.name === "open"));
	muxCoordinator.removePort(port);
	muxCoordinator.removePort(late.port);
});

test("已关闭的 SSE 退避重建并恢复所有端口，原生重连中的连接不重复创建", async () => {
	const sources: FakeEventSource[] = [];
	let stateCalls = 0;
	let appActive = false;
	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		initialBackoffMs: 10,
		maxBackoffMs: 20,
		createEventSource: (url) => {
			const source = new FakeEventSource(url);
			sources.push(source);
			return source;
		},
		fetchImpl: async (input, init) => {
			if (String(input) === "/api/events/capabilities") {
				stateCalls++;
				return Response.json({ stage: appActive ? "app_active" : "ready", multiplexStream: true });
			}
			const body = JSON.parse(String(init?.body)) as { sessions: string[] };
			return Response.json({ subscribedSessions: body.sessions });
		},
	});
	const tabA = createFakePort();
	const tabB = createFakePort();
	coordinator.updatePort(tabA.port, true, ["s1"]);
	coordinator.updatePort(tabB.port, false, ["s1"]);
	try {
		await new Promise((r) => setTimeout(r, 5));
		const first = sources[0]!;
		first.emit("state", { type: "stream_ready", subscribedSessions: [] });
		await new Promise((r) => setTimeout(r, 5));

		first.readyState = 0;
		first.onerror?.(new Event("error"));
		await new Promise((r) => setTimeout(r, 30));
		assert.equal(sources.length, 1, "CONNECTING 状态由原生 EventSource 恢复");

		first.readyState = 2;
		first.onerror?.(new Event("error"));
		await new Promise((r) => setTimeout(r, 30));
		assert.equal(sources.length, 2, "CLOSED 状态按退避重新建连");
		assert.equal(stateCalls, 2, "重建前重新检查通道状态");
		assert.equal(first.closed, true);
		const recovered = sources[1]!;
		assert.equal(recovered.url, first.url, "保留 clientId 以承接原订阅");
		tabA.messages.length = 0;
		tabB.messages.length = 0;
		recovered.onopen?.(new Event("open"));
		recovered.emit("state", { type: "stream_ready", subscribedSessions: ["s1"] });
		await new Promise((r) => setTimeout(r, 5));
		for (const tab of [tabA, tabB]) {
			assert.ok(tab.messages.some((m) => m.type === "session" && m.name === "open"));
		}
		recovered.emit("session", { sessionId: "s1", event: { type: "agent_end" } });
		assert.ok(tabB.messages.some((m) => m.type === "session" && m.name === "session"));

		appActive = true;
		recovered.readyState = 2;
		recovered.onerror?.(new Event("error"));
		await new Promise((r) => setTimeout(r, 30));
		assert.equal(coordinator.currentMode, "app_active");
		assert.equal(sources.length, 2, "软件端活跃时停止重建");
	} finally {
		coordinator.removePort(tabA.port);
		coordinator.removePort(tabB.port);
	}
});

test("分片销毁后取消 SSE 重建", async () => {
	const sources: FakeEventSource[] = [];
	const coordinator = new EventStreamCoordinator({
		initialBackoffMs: 10,
		createEventSource: (url) => {
			const source = new FakeEventSource(url);
			sources.push(source);
			return source;
		},
		fetchImpl: async () => Response.json({ stage: "ready", multiplexStream: true }),
	});
	const tab = createFakePort();
	coordinator.updatePort(tab.port, true, []);
	await new Promise((r) => setTimeout(r, 5));
	sources[0]!.readyState = 2;
	sources[0]!.onerror?.(new Event("error"));
	coordinator.removePort(tab.port);
	await new Promise((r) => setTimeout(r, 30));
	assert.equal(sources.length, 1);
	assert.equal(coordinator.activeShardCount, 0);
});

test("单在途订阅合并、握手恢复、业务 404 按会话剔除、失败退避与 32 会话自动分片", async () => {
	const sources: FakeEventSource[] = [];
	const puts: { url: string; key: string; body: { sessions: string[]; lastEventIds: Record<string, string> } }[] = [];
	let releaseFirstPut: (() => void) | undefined;
	const firstPutGate = new Promise<void>((resolve) => {
		releaseFirstPut = resolve;
	});
	let putMode: "gate" | "ok" | "not_found" | "fail_503" | "app_active" = "gate";

	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		initialBackoffMs: 40,
		maxBackoffMs: 100,
		createEventSource: (url) => {
			const s = new FakeEventSource(url);
			sources.push(s);
			return s;
		},
		fetchImpl: async (input, init) => {
			const url = String(input);
			if (url === "/api/events/capabilities") {
				return new Response(JSON.stringify({ stage: "ready", channelMode: "web_active", multiplexStream: true }), {
					status: 200,
				});
			}
			const headers = new Headers(init?.headers);
			const body = JSON.parse(String(init?.body)) as {
				sessions: string[];
				lastEventIds: Record<string, string>;
			};
			puts.push({ url, key: headers.get("Idempotency-Key") ?? "", body });

			if (putMode === "gate") {
				putMode = "ok";
				await firstPutGate;
				return new Response(JSON.stringify({ subscribedSessions: body.sessions }), { status: 200 });
			}
			if (putMode === "not_found" && body.sessions.includes("deleted-sess")) {
				return new Response(
					JSON.stringify({
						error: {
							code: "session_not_found",
							message: "订阅的会话不存在",
							sessionId: "deleted-sess",
						},
					}),
					{ status: 404 },
				);
			}
			if (putMode === "fail_503") {
				return new Response(JSON.stringify({ error: { code: "unavailable", message: "busy" } }), {
					status: 503,
				});
			}
			if (putMode === "app_active") {
				return new Response(JSON.stringify({ error: { code: "web_mode_inactive", message: "locked" } }), {
					status: 403,
				});
			}
			return new Response(JSON.stringify({ subscribedSessions: body.sessions }), { status: 200 });
		},
	});

	const tabA = createFakePort();
	const tabB = createFakePort();
	coordinator.updatePort(tabA.port, true, ["s1"]);
	await new Promise((r) => setTimeout(r, 5));
	sources[0]!.emit("state", { type: "stream_ready", subscribedSessions: [] }, "global:e0:1");
	await new Promise((r) => setTimeout(r, 5));
	assert.equal(puts.length, 1, "第一个 PUT(['s1']) 在途");

	// Rapid updates while first PUT is in flight must coalesce without issuing a 2nd concurrent PUT
	coordinator.updatePort(tabB.port, false, ["s2"]);
	coordinator.updatePort(tabA.port, true, ["s3"]);
	await new Promise((r) => setTimeout(r, 10));
	assert.equal(puts.length, 1, "在途期间不并发发起第二个 PUT");

	releaseFirstPut?.();
	await new Promise((r) => setTimeout(r, 10));
	assert.equal(puts.length, 2, "在途请求返回后立即补发合并后的最新集合");
	assert.notEqual(puts[0]!.key, puts[1]!.key, "追赶请求使用新的 Idempotency-Key");
	assert.deepEqual(puts[1]!.body.sessions.sort(), ["s2", "s3"]);

	// Record vector cursor on SSE event and verify stream_ready recovery sends lastEventIds
	sources[0]!.emit("session", { sessionId: "s2", event: { type: "agent_start" } }, "global:e0:2,s2:ep2:15,s3:ep3:4");
	coordinator.updatePort(tabB.port, false, []);
	await new Promise((r) => setTimeout(r, 10));
	coordinator.updatePort(tabB.port, false, ["s2"]);
	await new Promise((r) => setTimeout(r, 10));
	assert.equal(puts.at(-1)?.body.lastEventIds.s2, "ep2:15");

	// Business 404 session_not_found rejects only deleted-sess without switching to legacy mode
	putMode = "not_found";
	const tabDeleted = createFakePort();
	coordinator.updatePort(tabDeleted.port, false, ["deleted-sess"]);
	await new Promise((r) => setTimeout(r, 15));
	assert.equal(coordinator.currentMode, "multiplex", "业务 404 不触发单流回退");
	assert.equal(
		tabDeleted.messages.some((m) => m.type === "session_not_found" && m.sessionId === "deleted-sess"),
		true,
	);

	// 32-session automatic sharding: 33rd session creates a 2nd shard
	putMode = "ok";
	const manySessions = Array.from({ length: 33 }, (_, i) => `bulk-${i + 1}`);
	coordinator.updatePort(tabA.port, true, manySessions);
	await new Promise((r) => setTimeout(r, 10));
	assert.equal(coordinator.activeShardCount, 2, "第 33 个会话自动分配第 2 个分片");
	coordinator.updatePort(tabA.port, true, manySessions.slice(0, 2));
	await new Promise((r) => setTimeout(r, 10));
	assert.equal(coordinator.activeShardCount, 1, "空闲二级分片自动回收");

	// Transient 503 uses backoff instead of tight loop in finally
	const countBefore503 = puts.length;
	putMode = "fail_503";
	coordinator.updatePort(tabA.port, true, ["s-backoff"]);
	await new Promise((r) => setTimeout(r, 10));
	assert.equal(puts.length, countBefore503 + 1, "503 失败不在 finally 中无间隔连发");

	// 403 web_mode_inactive stops shards and enters app_active standby
	putMode = "app_active";
	sources[0]!.emit("state", { type: "stream_ready", subscribedSessions: [] });
	await new Promise((r) => setTimeout(r, 15));
	assert.equal(coordinator.currentMode, "app_active");
	assert.equal(coordinator.activeShardCount, 0);
});

test("截图完成事件仅单播到唯一最近活跃标签页，避免多标签页重复粘贴", async () => {
	const sources: FakeEventSource[] = [];
	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		createEventSource: (url) => {
			const s = new FakeEventSource(url);
			sources.push(s);
			return s;
		},
		fetchImpl: async (input) => {
			if (String(input) === "/api/events/capabilities") {
				return Response.json({ stage: "ready", channelMode: "web_active", multiplexStream: true, sessions: [] });
			}
			return Response.json({ subscribedSessions: [] });
		},
	});

	const tabA = createFakePort();
	const tabB = createFakePort();
	coordinator.updatePort(tabA.port, true, []);
	coordinator.updatePort(tabB.port, true, []);
	await new Promise((r) => setTimeout(r, 10));

	coordinator.updatePortActivity(tabA.port, true, 1000);
	coordinator.updatePortActivity(tabB.port, true, 2000);

	sources[0]!.emit("state", { type: "capture_ready", captureId: "c1", target: "web" });
	const capA1 = tabA.messages.filter((m) => m.type === "global" && m.name === "state");
	const capB1 = tabB.messages.filter((m) => m.type === "global" && m.name === "state");
	assert.equal(capA1.length, 0, "旧标签页不应收到 capture_ready");
	assert.equal(capB1.length, 1, "最近活跃可见标签页唯一收到 capture_ready");

	// tabB 切到后台，tabA 仍可见 -> 投递给 tabA
	coordinator.updatePortActivity(tabB.port, false, 3000);
	sources[0]!.emit("state", { type: "capture_ready", captureId: "c2", target: "web" });
	const capA2 = tabA.messages.filter((m) => m.type === "global" && m.name === "state");
	const capB2 = tabB.messages.filter((m) => m.type === "global" && m.name === "state");
	assert.equal(capA2.length, 1, "可见标签页优先于隐藏标签页收到 capture_ready");
	assert.equal(capB2.length, 1);

	// 全部标签页隐藏时不投递给任何隐藏页，待任一标签页恢复可见时唯一投递（B01）
	coordinator.updatePortActivity(tabA.port, false, 3500);
	sources[0]!.emit("state", { type: "capture_ready", captureId: "c3", target: "web" });
	assert.equal(tabA.messages.filter((m) => m.type === "global" && m.name === "state").length, 1);
	assert.equal(tabB.messages.filter((m) => m.type === "global" && m.name === "state").length, 1);

	coordinator.updatePortActivity(tabA.port, true, 4000);
	const capA3 = tabA.messages.filter((m) => m.type === "global" && m.name === "state");
	const capB3 = tabB.messages.filter((m) => m.type === "global" && m.name === "state");
	assert.equal(capA3.length, 2, "恢复可见后立即唯一收到缓冲的 capture_ready");
	assert.equal(capB3.length, 1, "仍隐藏的标签页不得收到缓冲的 capture_ready");

	// 普通 sessions_changed 仍然广播到全部标签页
	sources[0]!.emit("state", { type: "sessions_changed" });
	assert.equal(tabA.messages.filter((m) => m.type === "global" && m.name === "state").length, 3);
	assert.equal(tabB.messages.filter((m) => m.type === "global" && m.name === "state").length, 2);
});

test("手动剪刀 originTabId 与快截 capture_started 严格绑定发起标签页，避免切页串投（P1-03）", async () => {
	const sources: FakeEventSource[] = [];
	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		createEventSource: (url) => {
			const s = new FakeEventSource(url);
			sources.push(s);
			return s;
		},
		fetchImpl: async (input) => {
			if (String(input) === "/api/events/capabilities") {
				return Response.json({ stage: "ready", channelMode: "web_active", multiplexStream: true, sessions: [] });
			}
			return Response.json({ subscribedSessions: [] });
		},
	});

	const tabA = createFakePort();
	const tabB = createFakePort();
	coordinator.updatePort(tabA.port, true, [], true, "web-tab-a");
	coordinator.updatePort(tabB.port, true, [], true, "web-tab-b");
	await new Promise((r) => setTimeout(r, 10));

	// 即使 tabB 最近活跃，显式带 originTabId=web-tab-a 的结果仍优先投递给可见的 tabA
	coordinator.updatePortActivity(tabA.port, true, 1000);
	coordinator.updatePortActivity(tabB.port, true, 2000);
	sources[0]!.emit("state", {
		type: "capture_ready",
		captureId: "manual-1",
		target: "web",
		originTabId: "web-tab-a",
		originDraftKey: "cst-draft:s1",
	});
	const aManual = tabA.messages.filter((m) => m.type === "global" && m.name === "state");
	const bManual = tabB.messages.filter((m) => m.type === "global" && m.name === "state");
	assert.equal(aManual.length, 1, "发起页 tabA 可见时直接收回手动框选结果");
	assert.equal(bManual.length, 0, "tabB 不应截胡 tabA 发起的框选结果");

	// 快截在 t=0 触发时 tabA 为活跃页，编码期间切换到 tabB 且 tabA 隐藏：
	// 协调器把 originTabId=web-tab-a 写进 capture_ready 后交给 tabB，让 tabB 识别跨页并安全落入浮窗
	coordinator.updatePortActivity(tabA.port, true, 3000);
	coordinator.updatePortActivity(tabB.port, false, 2500);
	sources[0]!.emit("state", { type: "capture_started", captureId: "quick-1", target: "web", trigger: "quick" });
	coordinator.updatePortActivity(tabA.port, false, 3100);
	coordinator.updatePortActivity(tabB.port, true, 3200);
	sources[0]!.emit("state", { type: "capture_ready", captureId: "quick-1", target: "web", trigger: "quick" });

	const bQuick = tabB.messages.filter((m) => m.type === "global" && m.name === "state");
	assert.equal(bQuick.length, 1);
	const delivered = JSON.parse(bQuick[0]!.type === "global" ? (bQuick[0]!.data ?? "{}") : "{}") as {
		captureId?: string;
		originTabId?: string;
	};
	assert.equal(delivered.captureId, "quick-1");
	assert.equal(delivered.originTabId, "web-tab-a", "保留触发时的来源标签页，阻止 tabB 直插输入框");

	// capture_oversized 同样单播给活跃可见页，禁止多标签页重复弹超限提示
	sources[0]!.emit("state", {
		type: "capture_oversized",
		captureId: "over-1",
		target: "web",
		downloadUrl: "/api/capture/saved/over-1/download",
		fileName: "screenshot-test.png",
		message: "超出 12 MiB 上限",
	});
	const aOver = tabA.messages.filter(
		(m) => m.type === "global" && m.name === "state" && m.data?.includes('"capture_oversized"'),
	);
	const bOver = tabB.messages.filter(
		(m) => m.type === "global" && m.name === "state" && m.data?.includes('"capture_oversized"'),
	);
	assert.equal(aOver.length, 0, "隐藏页不应收到 capture_oversized");
	assert.equal(bOver.length, 1, "唯一活跃可见页收到 capture_oversized");
});

test("forceReconnect 先通知同分片的所有标签页，再重建 SSE 并确认订阅", async () => {
	const sources: FakeEventSource[] = [];
	const tabs = [createFakePort(), createFakePort()];
	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		createEventSource: (url) => {
			if (sources.length === 1) {
				for (const tab of tabs) {
					assert.ok(tab.messages.some((message) => message.type === "session" && message.name === "error"));
				}
			}
			const source = new FakeEventSource(url);
			sources.push(source);
			return source;
		},
		fetchImpl: async (input) => {
			if (String(input) === "/api/events/capabilities") {
				return Response.json({ stage: "ready", channelMode: "web_active", multiplexStream: true });
			}
			return Response.json({ subscribedSessions: ["s1"] });
		},
	});
	for (const tab of tabs) coordinator.updatePort(tab.port, true, ["s1"]);
	try {
		await new Promise<void>((resolve) => setImmediate(resolve));
		const first = sources[0]!;
		first.emit("state", { type: "stream_ready", subscribedSessions: ["s1"] });

		for (const tab of tabs) tab.messages.length = 0;
		coordinator.forceReconnect("s1");
		assert.equal(first.closed, true);
		assert.equal(sources.length, 2);
		const second = sources[1]!;
		assert.equal(second.url, first.url);
		second.onopen?.(new Event("open"));
		first.emit("state", { type: "stream_ready", subscribedSessions: ["s1"] });
		for (const tab of tabs) {
			assert.deepEqual(
				tab.messages.filter((message) => message.type === "session").map((message) => message.name),
				["error"],
			);
		}

		second.emit("state", { type: "stream_ready", subscribedSessions: ["s1"] });
		for (const tab of tabs) {
			assert.deepEqual(
				tab.messages.filter((message) => message.type === "session").map((message) => message.name),
				["error", "open"],
			);
		}
	} finally {
		for (const tab of tabs) coordinator.removePort(tab.port);
	}
});

test("订阅 PUT 超时后退避重试，不依赖新的 SSE 握手", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const sources: FakeEventSource[] = [];
	const signals: AbortSignal[] = [];
	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		initialBackoffMs: 10,
		subscriptionTimeoutMs: 20,
		createEventSource: (url) => {
			const source = new FakeEventSource(url);
			sources.push(source);
			return source;
		},
		fetchImpl: async (_input, init) => {
			if (init?.method === "GET") return Response.json({ multiplexStream: true });
			const signal = init?.signal;
			assert.ok(signal);
			signals.push(signal);
			if (signals.length > 1) return Response.json({ subscribedSessions: ["s1"] });
			return new Promise((_, reject) =>
				signal.addEventListener("abort", () => reject(signal.reason), { once: true }),
			);
		},
	});
	const turn = () => new Promise<void>((resolve) => setImmediate(resolve));
	const tab = createFakePort();
	coordinator.updatePort(tab.port, false, ["s1"]);
	try {
		await turn();
		sources[0]!.emit("state", { type: "stream_ready", subscribedSessions: [] });
		assert.equal(signals.length, 1);
		t.mock.timers.tick(20);
		assert.equal(signals[0]?.aborted, true);
		await turn();

		t.mock.timers.tick(9);
		assert.equal(signals.length, 1);
		t.mock.timers.tick(1);
		await turn();
		assert.equal(signals.length, 2);
		assert.equal(sources.length, 1);
		assert.ok(tab.messages.some((message) => message.type === "session" && message.name === "open"));
	} finally {
		coordinator.removePort(tab.port);
	}
});

test("断流或关闭分片将取消 PUT；旧代次的迟到响应不能确认订阅或清除新请求", async () => {
	const sources: FakeEventSource[] = [];
	const requests: { signal: AbortSignal; finish: (response: Response) => void }[] = [];
	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		createEventSource: (url) => {
			const source = new FakeEventSource(url);
			sources.push(source);
			return source;
		},
		fetchImpl: async (_input, init) => {
			if (init?.method === "GET") return Response.json({ multiplexStream: true });
			const signal = init?.signal;
			assert.ok(signal);
			// 模拟旧 PUT 的响应跨过连接切换，直到测试显式释放才结束。
			return new Promise<Response>((finish) => requests.push({ signal, finish }));
		},
	});
	const turn = () => new Promise<void>((resolve) => setImmediate(resolve));
	const tab = createFakePort();
	coordinator.updatePort(tab.port, true, ["s1"]);
	try {
		await turn();
		sources[0]!.emit("state", { type: "stream_ready", subscribedSessions: [] });
		assert.equal(requests.length, 1);

		coordinator.forceReconnect("s1");
		assert.equal(requests[0]?.signal.aborted, true);
		sources[1]!.emit("state", { type: "stream_ready", subscribedSessions: [] });
		assert.equal(requests.length, 2);

		requests[0]!.finish(Response.json({ subscribedSessions: ["s1"] }));
		await turn();
		assert.ok(!tab.messages.some((message) => message.type === "session" && message.name === "open"));
		coordinator.updatePort(tab.port, true, ["s1", "s2"]);
		assert.equal(requests.length, 2, "旧请求结束不释放新连接的请求槽");

		requests[1]!.finish(Response.json({ subscribedSessions: ["s1"] }));
		await turn();
		assert.equal(requests.length, 3);
		assert.ok(tab.messages.some((message) => message.type === "session" && message.name === "open"));
	} finally {
		coordinator.removePort(tab.port);
	}
	assert.equal(requests[2]?.signal.aborted, true);
	requests[2]!.finish(Response.json({ subscribedSessions: ["s1", "s2"] }));
	await turn();
	assert.ok(!tab.messages.some((message) => message.type === "session" && message.sessionId === "s2"));
});

test("旧能力探测在待机和最后一个端口离开时取消，迟到结果不影响新探测", async () => {
	const requests: Array<{ signal: AbortSignal; resolve: (response: Response) => void }> = [];
	const coordinator = new EventStreamCoordinator({
		fetchImpl: (_, init) => new Promise((resolve) => requests.push({ resolve, signal: init!.signal! })),
	});
	const { port } = createFakePort();
	coordinator.updatePort(port, true, []);
	coordinator.enterAppActive();
	assert.ok(requests[0].signal.aborted);
	coordinator.resumeFromStandby();
	requests[0].resolve(Response.json({ stage: "app_active" }));
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(coordinator.currentMode, "probing");
	coordinator.removePort(port);
	assert.ok(requests[1].signal.aborted);
	assert.equal(coordinator.currentMode, "unprobed");
});

test("无明确会话 ID 的 404 不会剔除正常订阅，截断响应不确认订阅", async () => {
	const source = new FakeEventSource("stream");
	let puts = 0;
	const coordinator = new EventStreamCoordinator({
		debounceMs: 0,
		createEventSource: () => source,
		fetchImpl: async (_, init) => {
			if (init?.method === "GET") return Response.json({ multiplexStream: true });
			return ++puts === 1 ? new Response(null, { status: 404 }) : new Response("{");
		},
	});
	const { port, messages } = createFakePort();
	coordinator.updatePort(port, true, ["s1"]);
	await new Promise((resolve) => setImmediate(resolve));
	for (let i = 0; i < 2; i++) {
		source.emit("state", { type: "stream_ready", subscribedSessions: [] });
		await new Promise((resolve) => setImmediate(resolve));
	}
	coordinator.removePort(port);
	assert.equal(puts, 2);
	assert.ok(!messages.some((m) => m.type === "session_not_found" || (m.type === "session" && m.name === "open")));
});
