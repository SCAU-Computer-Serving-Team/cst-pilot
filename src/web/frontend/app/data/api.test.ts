import assert from "node:assert/strict";
import { test } from "node:test";
import { apiJson, cancelOauthLogin, hasActiveForegroundRequests, openPwshShell, runBackgroundRequest } from "./api.ts";

test("打开内置终端只发同源空体 POST，拒绝不完整的启动回执", async (t) => {
	const receipt = { pid: 17, activeShells: 1, elevated: false };
	const replies = [Response.json(receipt), new Response('{"pid":'), Response.json({ pid: 17 })];
	t.mock.method(globalThis, "fetch", async (input: string, init: RequestInit) => {
		assert.equal(input, "/api/pwsh/shell");
		assert.equal(init.method, "POST");
		assert.equal(init.body, undefined);
		assert.equal(init.credentials, "same-origin");
		assert.equal(new Headers(init.headers).get("X-CST-Web-Request"), "1");
		return replies.shift();
	});
	assert.deepEqual(await openPwshShell(), receipt);
	for (let i = 0; i < 2; i++) await assert.rejects(openPwshShell(), { code: "invalid_response" });
	assert.equal(hasActiveForegroundRequests(), false);
});

test("取消授权只针对已知的流程，不发送空取消请求", async (t) => {
	const send = t.mock.method(globalThis, "fetch", async () => Response.json({ cancelled: true }));
	assert.deepEqual(await cancelOauthLogin("test", undefined), { cancelled: false });
	assert.deepEqual(await cancelOauthLogin("test", ""), { cancelled: false });
	assert.equal(send.mock.callCount(), 0);
	assert.deepEqual(await cancelOauthLogin("test", "flow-a"), { cancelled: true });
	assert.equal(send.mock.callCount(), 1);
});

test("API writes carry the local request header and a deduplication key", async () => {
	const original = globalThis.fetch;
	let request: Request | undefined;
	globalThis.fetch = async (input, init) => {
		request = new Request(new URL(String(input), "http://127.0.0.1:52831"), init);
		return Response.json({ providerId: "probe", type: "api_key" });
	};
	try {
		const result = await apiJson<{ providerId: string }>("/api/auth/probe/api-key", {
			method: "PUT",
			body: { key: "test-secret" },
		});
		assert.equal(result.providerId, "probe");
		assert.equal(request?.method, "PUT");
		assert.equal(request?.headers.get("X-CST-Web-Request"), "1");
		assert.match(request?.headers.get("Idempotency-Key") ?? "", /^[0-9a-f-]{36}$/);
		assert.equal(request?.headers.get("Content-Type"), "application/json");
		assert.deepEqual(await request?.json(), { key: "test-secret" });
	} finally {
		globalThis.fetch = original;
	}
});

test("API errors use the server message without exposing submitted credentials", async () => {
	const original = globalThis.fetch;
	globalThis.fetch = async () =>
		Response.json({ error: { code: "invalid_request", message: "请求的密钥格式无效" } }, { status: 400 });
	try {
		await assert.rejects(
			apiJson("/api/auth/probe/api-key", { method: "PUT", body: { key: "test-secret" } }),
			(error: Error) => error.message === "请求的密钥格式无效" && !error.message.includes("test-secret"),
		);
	} finally {
		globalThis.fetch = original;
	}
});

test("页面离开后忽略迟到的账号和截图回包", async (t) => {
	const controller = new AbortController();
	t.mock.method(globalThis, "fetch", async () => Response.json({ providers: [] }));
	const requests = ["/api/auth", "/api/capture/test"].map((path) => apiJson(path, { signal: controller.signal }));
	controller.abort();
	for (const request of requests) await assert.rejects(request, { name: "AbortError" });
});

test("network errors give an actionable local-service message", async () => {
	const original = globalThis.fetch;
	globalThis.fetch = async () => {
		throw new TypeError("Failed to fetch");
	};
	try {
		await assert.rejects(apiJson("/api/auth"), /请确认程序仍在运行/);
	} finally {
		globalThis.fetch = original;
	}
});

test("设置和详情预载共用一个名额，并在前台读取之后执行", async () => {
	const previousFetch = globalThis.fetch;
	let finishForeground!: (value: Response) => void;
	let finishSettings!: () => void;
	const calls: string[] = [];
	globalThis.fetch = async () =>
		new Promise((resolve) => {
			finishForeground = resolve;
		});
	try {
		const foreground = apiJson("/foreground");
		const settings = runBackgroundRequest(async () => {
			calls.push("settings");
			await new Promise<void>((resolve) => {
				finishSettings = resolve;
			});
		});
		const detail = runBackgroundRequest(async () => {
			calls.push("detail");
		});
		await Promise.resolve();
		assert.deepEqual(calls, []);
		finishForeground(Response.json({}));
		await foreground;
		await Promise.resolve();
		assert.deepEqual(calls, ["settings"]);
		finishSettings();
		await Promise.all([settings, detail]);
		assert.deepEqual(calls, ["settings", "detail"]);
	} finally {
		globalThis.fetch = previousFetch;
	}
});

test("成功状态下的截断 JSON 仍为失败，允许明确的无内容响应", async (t) => {
	t.mock.method(globalThis, "fetch", async () => new Response('{"settings":'));
	await assert.rejects(apiJson("/api/settings"), { code: "invalid_json" });
	t.mock.method(globalThis, "fetch", async () => new Response(null, { status: 204 }));
	assert.equal(await apiJson("/api/logs"), null);
});
