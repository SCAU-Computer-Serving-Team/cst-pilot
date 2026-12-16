import assert from "node:assert/strict";
import test from "node:test";
import { installSafeViewTransition } from "./safe-view-transition.ts";

test("快速连续导航打断 ViewTransition 时吞掉 AbortError 且不产生未处理拒绝", async () => {
	const unhandled: unknown[] = [];
	const onUnhandled = (reason: unknown) => {
		unhandled.push(reason);
	};
	process.on("unhandledRejection", onUnhandled);
	try {
		let skipped = false;
		const abortErr = new DOMException("Transition was skipped. New ViewTransition started", "AbortError");
		const fakeDoc: Pick<Document, "startViewTransition"> = {
			startViewTransition: (() =>
				({
					ready: Promise.reject(abortErr),
					updateCallbackDone: Promise.resolve(undefined),
					finished: Promise.reject(abortErr),
					skipTransition() {
						skipped = true;
					},
					types: new Set<string>(),
				}) as unknown as ViewTransition) as Document["startViewTransition"],
		};

		const restore = installSafeViewTransition(fakeDoc);
		const vt = fakeDoc.startViewTransition(() => {});
		let finallyRan = false;
		await vt.finished.finally(() => {
			finallyRan = true;
		});
		vt.skipTransition();

		await new Promise((resolve) => setTimeout(resolve, 10));
		assert.equal(finallyRan, true);
		assert.equal(skipped, true);
		assert.deepEqual(unhandled, []);
		restore();
	} finally {
		process.off("unhandledRejection", onUnhandled);
	}
});

test("非 AbortError 异常仍会正常抛出，且重复安装幂等", async () => {
	const realErr = new TypeError("callback failed");
	const fakeDoc: Pick<Document, "startViewTransition"> = {
		startViewTransition: (() =>
			({
				ready: Promise.resolve(undefined),
				updateCallbackDone: Promise.reject(realErr),
				finished: Promise.reject(realErr),
				skipTransition() {},
				types: new Set<string>(),
			}) as unknown as ViewTransition) as Document["startViewTransition"],
	};

	const restore1 = installSafeViewTransition(fakeDoc);
	const wrappedFn = fakeDoc.startViewTransition;
	const restore2 = installSafeViewTransition(fakeDoc);
	assert.equal(fakeDoc.startViewTransition, wrappedFn);

	const vt = fakeDoc.startViewTransition(() => {});
	await assert.rejects(vt.finished, { name: "TypeError", message: "callback failed" });
	await assert.rejects(vt.updateCallbackDone, { name: "TypeError", message: "callback failed" });

	restore2();
	assert.equal(fakeDoc.startViewTransition, wrappedFn);
	restore1();
});
