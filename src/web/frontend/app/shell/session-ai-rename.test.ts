import assert from "node:assert/strict";
import { test } from "node:test";
import {
	collectTitleWordEndIndices,
	computeTitleRevealStepMs,
	splitStreamTokens,
} from "../conversation/stream-word-tokens.ts";
import {
	aiRenameSessions,
	createAiRenameScheduler,
	formatTitleFailureNotice,
	MAX_AI_RENAME_CONCURRENCY,
	type ResetTitleResponse,
	resetSessionTitle,
	resolveBatchMenuTargets,
	sanitizeTitleFailureReason,
} from "./session-ai-rename.ts";

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (reason?: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

test("aiRenameSessions 严格限制并发上限为 3 并在单条完成后即时回调刷新", async () => {
	const targets = Array.from({ length: 7 }, (_, i) => ({ id: `s-${i + 1}`, title: `会话 ${i + 1}` }));
	const gates = new Map(targets.map((t) => [t.id, deferred<ResetTitleResponse>()]));
	let inFlight = 0;
	let peakConcurrency = 0;
	const refreshed: string[] = [];

	const pending = aiRenameSessions(targets, {
		concurrency: 10,
		rename: async (id) => {
			inFlight++;
			peakConcurrency = Math.max(peakConcurrency, inFlight);
			try {
				return await gates.get(id)!.promise;
			} finally {
				inFlight--;
			}
		},
		onItemSuccess: (item) => {
			refreshed.push(item.id);
		},
	});

	// 初始仅启动 3 个并发工作协程
	await Promise.resolve();
	assert.equal(inFlight, MAX_AI_RENAME_CONCURRENCY);
	assert.equal(peakConcurrency, MAX_AI_RENAME_CONCURRENCY);

	// 第 2 条先完成后应立即触发刷新回调，不必等待全部结束
	gates.get("s-2")!.resolve({ id: "s-2", name: "磁盘空间清理", retried: false, truncated: false });
	await Promise.resolve();
	await Promise.resolve();
	assert.deepEqual(refreshed, ["s-2"]);

	// 依次放行其余任务
	for (const id of ["s-1", "s-3", "s-4", "s-5", "s-6", "s-7"]) {
		gates.get(id)!.resolve({ id, name: `新标题-${id}`, retried: false, truncated: false });
		await Promise.resolve();
	}

	const result = await pending;
	assert.equal(peakConcurrency, MAX_AI_RENAME_CONCURRENCY);
	assert.equal(result.succeeded.length, 7);
	assert.equal(result.failed.length, 0);
	assert.equal(refreshed.length, 7);
	assert.deepEqual(
		result.succeeded.map((item) => item.id),
		targets.map((item) => item.id),
	);
});

test("aiRenameSessions 汇总部分与全部失败，不中断其余会话且空标题回退为新对话", async () => {
	const refreshed: string[] = [];
	const result = await aiRenameSessions(
		[
			{ id: "ok-1", title: "正常会话" },
			{ id: "fail-1", title: "   " },
			{ id: "fail-2", title: "网络排查" },
			{ id: "ok-2", title: "启动项优化" },
		],
		{
			rename: async (id) => {
				if (id === "fail-1") throw new Error("OpenAI 凭据无效或已过期，请在「设置 · 提供商」更新后重试。");
				if (id === "fail-2") throw new Error("OpenAI 请求过于频繁，请稍后重试或切换其他模型。");
				return { id, name: `已命名-${id}`, retried: id === "ok-2", truncated: false };
			},
			onItemSuccess: (item) => {
				refreshed.push(item.id);
			},
		},
	);

	assert.deepEqual(
		result.succeeded.map((item) => [item.id, item.name, item.retried]),
		[
			["ok-1", "已命名-ok-1", false],
			["ok-2", "已命名-ok-2", true],
		],
	);
	assert.deepEqual(result.failed, [
		{ id: "fail-1", title: "新对话", reason: "OpenAI 凭据无效或已过期，请在「设置 · 提供商」更新后重试。" },
		{ id: "fail-2", title: "网络排查", reason: "OpenAI 请求过于频繁，请稍后重试或切换其他模型。" },
	]);
	assert.deepEqual(refreshed.sort(), ["ok-1", "ok-2"]);
});

test("aiRenameSessions 空列表直接返回且按会话 ID 去重", async () => {
	const calls: string[] = [];
	assert.deepEqual(
		await aiRenameSessions([], {
			rename: async (id) => {
				calls.push(id);
				return { id, name: "标题", retried: false, truncated: false };
			},
		}),
		{ succeeded: [], failed: [] },
	);
	assert.equal(calls.length, 0);

	const dupCalls: string[] = [];
	const result = await aiRenameSessions(
		[
			{ id: "dup", title: "重复一" },
			{ id: "dup", title: "重复二" },
		],
		{
			rename: async (id) => {
				dupCalls.push(id);
				return { id, name: "去重结果", retried: false, truncated: false };
			},
		},
	);
	assert.deepEqual(dupCalls, ["dup"]);
	assert.equal(result.succeeded.length, 1);
	assert.equal(result.succeeded[0]?.name, "去重结果");
});

test("resetSessionTitle 发送 POST 空 JSON 对象并携带 Idempotency-Key 头", async (context) => {
	const seen: { url: string; method?: string; body?: string; hasKey: boolean }[] = [];
	context.mock.method(globalThis, "fetch", async (input: string, init?: RequestInit) => {
		const headers = (init?.headers ?? {}) as Record<string, string>;
		seen.push({
			url: input,
			method: init?.method,
			body: typeof init?.body === "string" ? init.body : undefined,
			hasKey: Boolean(headers["Idempotency-Key"]),
		});
		if (input.includes("fail")) {
			return new Response(JSON.stringify({ error: { code: "auth_error", message: "服务凭据无效" } }), {
				status: 401,
				headers: { "Content-Type": "application/json" },
			});
		}
		return new Response(JSON.stringify({ id: "a/b", name: "硬盘空间分析", retried: false, truncated: false }), {
			status: 200,
			headers: { "Content-Type": "application/json" },
		});
	});

	const ok = await resetSessionTitle("a/b");
	assert.deepEqual(ok, { id: "a/b", name: "硬盘空间分析", retried: false, truncated: false });
	assert.deepEqual(seen[0], {
		url: "/api/sessions/a%2Fb/reset-title",
		method: "POST",
		body: "{}",
		hasKey: true,
	});

	await assert.rejects(() => resetSessionTitle("fail-id"), /服务凭据无效/);
});

test("resolveBatchMenuTargets：右键行在已选集合内作用于全部已选，否则仅作用于右键行", () => {
	const sessions = [
		{ id: "s1", title: "会话一" },
		{ id: "s2", title: "会话二" },
		{ id: "s3", title: "会话三" },
	];
	const selected = new Set(["s1", "s3"]);

	assert.deepEqual(
		resolveBatchMenuTargets(sessions, selected, sessions[2]!).map((s) => s.id),
		["s1", "s3"],
	);
	assert.deepEqual(
		resolveBatchMenuTargets(sessions, selected, sessions[1]!).map((s) => s.id),
		["s2"],
	);
	assert.deepEqual(
		resolveBatchMenuTargets(sessions, new Set(), sessions[0]!).map((s) => s.id),
		["s1"],
	);
});

test("createAiRenameScheduler 跨重叠批次严格限制总并发 <= 3，AbortSignal 中断后停止继续拉取", async () => {
	const scheduler = createAiRenameScheduler(MAX_AI_RENAME_CONCURRENCY);
	const ac = new AbortController();
	const gates = new Map<string, ReturnType<typeof deferred<ResetTitleResponse>>>();
	const started: string[] = [];
	let active = 0;
	let peak = 0;

	const rename = async (id: string, signal?: AbortSignal) => {
		started.push(id);
		const gate = deferred<ResetTitleResponse>();
		gates.set(id, gate);
		active++;
		peak = Math.max(peak, active);
		const onAbort = () => gate.reject(new DOMException("Aborted", "AbortError"));
		signal?.addEventListener("abort", onAbort, { once: true });
		try {
			return await gate.promise;
		} finally {
			signal?.removeEventListener("abort", onAbort);
			active--;
		}
	};

	const b1 = aiRenameSessions(
		[
			{ id: "a1", title: "A1" },
			{ id: "a2", title: "A2" },
			{ id: "a3", title: "A3" },
		],
		{ scheduler, signal: ac.signal, rename },
	);
	const b2 = aiRenameSessions(
		[
			{ id: "b1", title: "B1" },
			{ id: "b2", title: "B2" },
			{ id: "b3", title: "B3" },
		],
		{ scheduler, signal: ac.signal, rename },
	);

	await Promise.resolve();
	await Promise.resolve();
	assert.equal(active, 3);
	assert.equal(peak, 3);
	assert.deepEqual(started, ["a1", "a2", "a3"]);

	// 放行 a1 后 b1 才能进入，随后触发通道切换中断，剩余 b2/b3 不应启动
	gates.get("a1")!.resolve({ id: "a1", name: "标题A1", retried: false, truncated: false });
	await Promise.resolve();
	await Promise.resolve();
	await Promise.resolve();
	assert.equal(peak, 3);

	ac.abort();
	const [r1, r2] = await Promise.all([b1, b2]);
	assert.equal(r1.succeeded.length, 1);
	assert.equal(r1.failed.length, 0);
	assert.equal(r2.failed.length, 0);
	assert.ok(!started.includes("b2"));
	assert.ok(!started.includes("b3"));
});

test("sanitizeTitleFailureReason 脱敏凭据并清洗中文感叹号", () => {
	const cleaned = sanitizeTitleFailureReason(
		"请求失败！Bearer sk-secret123 https://host/?ticket=abc&api_key=xyz",
		"兜底",
	);
	assert.ok(!cleaned.includes("！"), "不应残留中文感叹号");
	assert.ok(!cleaned.includes("sk-secret123"), "应脱敏 Bearer 凭据");
	assert.ok(!cleaned.includes("ticket=abc"), "应脱敏 ticket 参数");
	assert.ok(!cleaned.includes("api_key=xyz"), "应脱敏 api_key 参数");
	assert.equal(sanitizeTitleFailureReason("   ", "兜底"), "兜底");
});

test("formatTitleFailureNotice 覆盖手动与自动 5 种失败文案分支且不含中文感叹号", () => {
	assert.equal(
		formatTitleFailureNotice({
			kind: "manual_single",
			succeededCount: 0,
			items: [{ sessionId: "s1", title: "网络排查", reason: "请求超时！" }],
		}),
		"AI 重命名失败（网络排查）：请求超时。",
	);
	assert.equal(
		formatTitleFailureNotice({
			kind: "manual_batch",
			succeededCount: 0,
			items: [{ sessionId: "s1", title: "  ", reason: "Bearer tok123 失败" }],
		}),
		"AI 重命名失败（新对话）：Bearer [已隐藏] 失败",
	);
	assert.equal(
		formatTitleFailureNotice({
			kind: "manual_batch",
			succeededCount: 3,
			items: [{ sessionId: "s1", title: "磁盘清理", reason: "频率受限！" }],
		}),
		"已完成 3 个会话，1 个失败（磁盘清理）：频率受限。",
	);
	assert.equal(
		formatTitleFailureNotice({
			kind: "manual_batch",
			succeededCount: 2,
			items: [
				{ sessionId: "s1", title: "网络排查", reason: "请求超时！" },
				{ sessionId: "s2", title: "启动优化", reason: "服务不可用" },
			],
		}),
		"已完成 2 个会话，2 个 AI 重命名失败：请求超时。",
	);
	assert.equal(
		formatTitleFailureNotice({
			kind: "manual_batch",
			succeededCount: 0,
			items: [
				{ sessionId: "s1", title: "网络排查", reason: "凭据无效" },
				{ sessionId: "s2", title: "启动优化", reason: "凭据无效" },
			],
		}),
		"2 个会话 AI 重命名失败：凭据无效",
	);
	assert.equal(
		formatTitleFailureNotice({
			kind: "automatic",
			succeededCount: 0,
			items: [{ sessionId: "a1", title: "磁盘清理", reason: "超时！" }],
		}),
		"自动命名失败（磁盘清理）：超时。",
	);
	assert.equal(
		formatTitleFailureNotice({
			kind: "automatic",
			succeededCount: 0,
			items: [
				{ sessionId: "a1", title: "磁盘清理", reason: "超时" },
				{ sessionId: "a2", title: "日志检查", reason: "超时" },
			],
		}),
		"2 个会话自动命名失败：超时",
	);
	assert.equal(
		formatTitleFailureNotice({
			kind: "manual_single",
			succeededCount: 0,
			items: [],
		}),
		"",
	);
});

test("splitStreamTokens、collectTitleWordEndIndices 与 computeTitleRevealStepMs 正确切分中英混排标题与组合字素簇并夹紧步长", () => {
	const tokens = splitStreamTokens("修复 React19 状态同步！");
	assert.deepEqual(tokens, ["修", "复", " ", "React19", " ", "状", "态", "同", "步！"]);
	const wordEnds = collectTitleWordEndIndices(tokens);
	assert.deepEqual(wordEnds, [1, 2, 4, 6, 7, 8, 9]);
	assert.equal(tokens.slice(0, wordEnds[2]).join(""), "修复 React19");

	assert.deepEqual(splitStreamTokens("👍🏽🇨🇳 cafe\u0301"), ["👍🏽", "🇨🇳", " ", "caf", "e\u0301"]);

	assert.equal(computeTitleRevealStepMs(1), 48);
	assert.equal(computeTitleRevealStepMs(10), 42);
	assert.equal(computeTitleRevealStepMs(30), 26);
});
