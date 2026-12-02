import assert from "node:assert/strict";
import { test } from "node:test";
import { attachWebLogReporter, reportWebLog } from "./web-log.ts";

test("reportWebLog posts same-origin header and silently swallows transport or 429 failures", async () => {
	const seen: { url: string; init?: RequestInit }[] = [];
	const fakeFetch: typeof fetch = async (input, init) => {
		seen.push({ url: String(input), init });
		return new Response(null, { status: 429 });
	};

	reportWebLog(
		{
			level: "warn",
			eventName: "web.worker_state",
			message: "SharedWorker fallback",
			attributes: { workerState: "fallback_tab_coordinator", workerShardCount: 1 },
		},
		fakeFetch,
	);
	// Recursive `/api/logs/web` routePath is ignored.
	reportWebLog(
		{
			level: "error",
			eventName: "web.api_failure",
			message: "recursive",
			attributes: { routePath: "/api/logs/web", httpStatus: 429 },
		},
		fakeFetch,
	);

	assert.equal(seen.length, 1);
	assert.equal(seen[0]?.url, "/api/logs/web");
	const headers = new Headers(seen[0]?.init?.headers);
	assert.equal(headers.get("X-CST-Web-Request"), "1");
	const body = JSON.parse(String(seen[0]?.init?.body));
	assert.equal(body.eventName, "web.worker_state");
	assert.equal(body.level, "warn");
});

test("attachWebLogReporter captures window error events and detaches cleanly", () => {
	const target = new EventTarget();
	let count = 0;
	const fakeFetch: typeof fetch = async () => {
		count += 1;
		throw new TypeError("offline");
	};
	const detach = attachWebLogReporter(target, fakeFetch);
	const evt = Object.assign(new Event("error"), { message: "render crash", lineno: 42 });
	target.dispatchEvent(evt);
	assert.equal(count, 1);
	detach();
	target.dispatchEvent(evt);
	assert.equal(count, 1);
});

test("reportWebLog bounds UTF-8 encoded JSON body under 8 KiB even with huge multi-byte error strings", () => {
	let capturedBody = "";
	const fakeFetch: typeof fetch = async (_input, init) => {
		capturedBody = String(init?.body ?? "");
		return new Response(null, { status: 204 });
	};
	reportWebLog(
		{
			level: "error",
			eventName: "web.unhandled_error",
			message: "超长浏览器异常描述".repeat(600),
			error: {
				errorKind: "window_error",
				errorMessage: "堆栈详情🔥".repeat(1200),
			},
		},
		fakeFetch,
	);
	const byteLen = new TextEncoder().encode(capturedBody).byteLength;
	assert.ok(byteLen > 0 && byteLen <= 8000, `expected <= 8000 bytes, got ${byteLen}`);
	const parsed = JSON.parse(capturedBody);
	assert.equal(parsed.eventName, "web.unhandled_error");
});
