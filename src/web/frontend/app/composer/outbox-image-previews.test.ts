import assert from "node:assert/strict";
import { test } from "node:test";
import {
	getOutboxImagePreviews,
	holdOutboxImagePreviews,
	releaseOutboxImagePreviews,
	setOutboxImagePreviews,
} from "./draft-images.ts";

test("正式快照接管后，已有灯箱仍保留旧图，最后一个引用退出才撤销 URL", async () => {
	const blob = new Blob(["screenshot"], { type: "image/png" });
	setOutboxImagePreviews("m", [{ instanceId: "i", hash: "h", mimeType: blob.type, blob, url: "" }]);
	const previews = getOutboxImagePreviews("m")!;
	const url = previews[0]!.url;
	const releaseFirst = holdOutboxImagePreviews("m", previews);
	const releaseSecond = holdOutboxImagePreviews("m", previews);
	releaseOutboxImagePreviews("m");
	assert.equal(getOutboxImagePreviews("m"), undefined);
	releaseFirst();
	releaseFirst();
	assert.equal(await (await fetch(url)).text(), "screenshot");
	releaseSecond();
	await assert.rejects(fetch(url));
});
