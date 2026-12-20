import assert from "node:assert/strict";
import { test } from "node:test";
import { IDBFactory } from "fake-indexeddb";
import { OUTBOX_KEY } from "../data/message-outbox.ts";
import { sendOutboxMessage } from "../data/message-outbox-send.ts";
import { parseImageHashes, REFERENCE_PREFIX, RELOAD_GRACE_MS, readDraftImageHashes } from "./draft-image-references.ts";
import {
	addImage,
	addStagedCaptureImage,
	collectDraftImages,
	deleteOutboxImageMeta,
	encodeImages,
	getOutboxImageMeta,
	loadImages,
	releaseImageHolds,
	setOutboxImageMeta,
	stripCaptureEnv,
} from "./draft-images.ts";

class MemoryStorage implements Storage {
	private values = new Map<string, string>();
	get length() {
		return this.values.size;
	}
	clear() {
		this.values.clear();
	}
	getItem(key: string) {
		return this.values.get(key) ?? null;
	}
	key(index: number) {
		return [...this.values.keys()][index] ?? null;
	}
	removeItem(key: string) {
		this.values.delete(key);
	}
	setItem(key: string, value: string) {
		this.values.set(key, value);
	}
}

const local = new MemoryStorage();
const session = new MemoryStorage();
const held = new Set<string>();
let queued = Promise.resolve<unknown>(undefined);
const locks = {
	request(name: string, work: () => Promise<unknown>) {
		if (name.includes(":owner:")) {
			held.add(name);
			return work();
		}
		const result = queued.then(work);
		queued = result.catch(() => {});
		return result;
	},
	async query() {
		return { held: [...held].map((name) => ({ name })) };
	},
};
Object.defineProperties(globalThis, {
	indexedDB: { configurable: true, value: new IDBFactory() },
	localStorage: { configurable: true, value: local },
	sessionStorage: { configurable: true, value: session },
	navigator: { configurable: true, value: { locks } },
	window: { configurable: true, value: new EventTarget() },
});
const PNG_MAGIC = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const file = (text: string) => new File([PNG_MAGIC, text], "test.png", { type: "image/png" });
async function has(hash: string) {
	const images = await loadImages([hash]);
	for (const image of images) URL.revokeObjectURL(image.url);
	return images.length === 1;
}

function resetReferences() {
	local.clear();
	session.clear();
}

test("启动扫描包含本标签页所有会话，重复 hash 合并，损坏记录拒绝回收", () => {
	resetReferences();
	session.setItem("cst-draft:new:images", '["a", "a"]');
	session.setItem("cst-draft:s1:images", '["b"]');
	session.setItem("unrelated:images", '["c"]');
	assert.deepEqual(readDraftImageHashes(session), ["a", "b"]);
	assert.deepEqual(parseImageHashes(session.getItem("cst-draft:new:images")), ["a", "a"]);
	assert.deepEqual(parseImageHashes(null), []);
	assert.throws(() => parseImageHashes("[1]"));
	session.setItem("cst-draft:s2:images", "{");
	assert.throws(() => readDraftImageHashes(session));
});

test("乐观发送备份和保留草稿持有图片；回执承接并移除全部引用后才回收", async () => {
	resetReferences();
	const image = await addImage(file("outgoing"), 0);
	session.setItem(
		OUTBOX_KEY,
		JSON.stringify([
			{
				id: "outgoing",
				sessionId: "s1",
				fromHome: false,
				createdAt: Date.now(),
				text: "图片",
				serialized: "图片",
				images: [image.hash],
				state: "unknown",
				attempted: true,
			},
		]),
	);
	await releaseImageHolds([image]);
	assert.equal(await has(image.hash), true);
	session.setItem("cst-draft:s1:saved", JSON.stringify([{ text: "先前草稿", images: [image.hash] }]));
	session.removeItem(OUTBOX_KEY);
	await collectDraftImages();
	assert.equal(await has(image.hash), true);
	session.removeItem("cst-draft:s1:saved");
	await collectDraftImages();
	assert.equal(await has(image.hash), false);
	URL.revokeObjectURL(image.url);
});

test("异步写入期间保留图片；提交草稿后保留；删除引用后回收字节", async () => {
	resetReferences();
	const image = await addImage(file("pending"), 0);
	await collectDraftImages();
	assert.equal(await has(image.hash), true);
	session.setItem("cst-draft:new:images", JSON.stringify([image.hash]));
	await releaseImageHolds([image]);
	assert.equal(await has(image.hash), true);
	session.removeItem("cst-draft:new:images");
	assert.equal(await collectDraftImages(), 1);
	assert.equal(await has(image.hash), false);
	URL.revokeObjectURL(image.url);
});

test("发送成功只清当前会话，切换页面后其他草稿仍可恢复", async () => {
	resetReferences();
	const a = await addImage(file("session-a"), 0);
	const b = await addImage(file("session-b"), 0);
	session.setItem("cst-draft:a:images", JSON.stringify([a.hash]));
	session.setItem("cst-draft:b:images", JSON.stringify([b.hash]));
	await releaseImageHolds([a, b]);
	session.removeItem("cst-draft:a:images");
	await collectDraftImages();
	assert.equal(await has(a.hash), false);
	assert.equal(await has(b.hash), true);
	URL.revokeObjectURL(a.url);
	URL.revokeObjectURL(b.url);
});

test("其他标签页即使长期未更新引用，存活锁仍保护共享图片", async () => {
	resetReferences();
	const image = await addImage(file("other-tab"), 0);
	local.setItem(`${REFERENCE_PREFIX}other`, JSON.stringify({ hashes: [image.hash], updatedAt: 0 }));
	held.add("cst-draft-images:owner:other");
	await releaseImageHolds([image]);
	assert.equal(await has(image.hash), true);
	held.delete("cst-draft-images:owner:other");
	await collectDraftImages();
	assert.equal(await has(image.hash), false);
	assert.equal(local.getItem(`${REFERENCE_PREFIX}other`), null);
	URL.revokeObjectURL(image.url);
});

test("关闭标签页保留刷新宽限，过期后回收；损坏引用时停止删除", async () => {
	resetReferences();
	const image = await addImage(file("reload"), 0);
	local.setItem(`${REFERENCE_PREFIX}previous`, JSON.stringify({ hashes: [image.hash], updatedAt: Date.now() }));
	await releaseImageHolds([image]);
	assert.equal(await has(image.hash), true);
	local.setItem(`${REFERENCE_PREFIX}broken`, "{");
	await assert.rejects(collectDraftImages);
	assert.equal(await has(image.hash), true);
	local.removeItem(`${REFERENCE_PREFIX}broken`);
	local.setItem(
		`${REFERENCE_PREFIX}previous`,
		JSON.stringify({ hashes: [image.hash], updatedAt: Date.now() - RELOAD_GRACE_MS - 1 }),
	);
	await collectDraftImages();
	assert.equal(await has(image.hash), false);
	URL.revokeObjectURL(image.url);
});

test("重复内容的并发写入分别持有引用，批次失败不清其他批次", async () => {
	resetReferences();
	const [a, b] = await Promise.all([addImage(file("duplicate"), 0), addImage(file("duplicate"), 0)]);
	assert.equal(a.hash, b.hash);
	await releaseImageHolds([a]);
	assert.equal(await has(b.hash), true);
	await releaseImageHolds([b]);
	assert.equal(await has(b.hash), false);
	URL.revokeObjectURL(a.url);
	URL.revokeObjectURL(b.url);
});

test("a live tab that has not published references yet blocks deletion", async () => {
	resetReferences();
	const image = await addImage(file("starting-tab"), 0);
	held.add("cst-draft-images:owner:starting");
	await releaseImageHolds([image]);
	assert.equal(await has(image.hash), true);
	held.delete("cst-draft-images:owner:starting");
	await collectDraftImages();
	assert.equal(await has(image.hash), false);
	URL.revokeObjectURL(image.url);
});

test("格式、损坏字节和预算错误不写入图片", async () => {
	await assert.rejects(addImage(new File(["bad"], "test.svg", { type: "image/svg+xml" }), 0), /仅支持/);
	await assert.rejects(addImage(new File(["not a valid png"], "corrupt.png", { type: "image/png" }), 0), /图片不完整/);
	await assert.rejects(addImage(file("too-large"), 12 * 1024 * 1024), /12 MiB/);
});

test("截图不写入浏览器 IndexedDB，通过服务端暂存引用跨刷新恢复 envContext；普通图不继承环境信息（P0-07 / B05）", async () => {
	resetReferences();
	const env = { summaryText: "win-captured", foregroundWindow: { title: "错误窗口" } };
	const captured = addStagedCaptureImage({ id: "cap-1", file: file("same-pixels"), envContext: env }, 0);
	const plain = await addImage(file("same-pixels"), 0);
	assert.equal(captured.hash, "staged:cap-1");
	assert.notEqual(captured.hash, plain.hash);
	assert.notEqual(captured.instanceId, plain.instanceId);
	assert.deepEqual(captured.envContext, env);
	assert.equal(plain.envContext, undefined);

	// 截图引用不进入 IndexedDB 回收列表
	session.setItem("cst-draft:s1:images", JSON.stringify([captured.hash, plain.hash]));
	assert.deepEqual(readDraftImageHashes(session), [plain.hash]);

	// 模拟页面刷新（无内存 meta），通过 GET /api/capture/:id/staged?claimant=... 完整恢复图片与 envContext
	const prevFetch = globalThis.fetch;
	let stagedAvailable = true;
	globalThis.fetch = (async (input: RequestInfo | URL) => {
		const url = String(input);
		if (url.startsWith("/api/capture/cap-1/staged?claimant=")) {
			if (!stagedAvailable) {
				return new Response(JSON.stringify({ error: { code: "not_found", message: "已清理" } }), { status: 404 });
			}
			return Response.json({
				id: "cap-1",
				mimeType: "image/png",
				dataBase64: btoa("same-pixels"),
				trigger: "quick",
				envContext: env,
			});
		}
		throw new Error(`unexpected fetch: ${url}`);
	}) as typeof fetch;

	try {
		const reloadedPlain = await loadImages([plain.hash]);
		assert.equal(reloadedPlain.length, 1);
		assert.equal(reloadedPlain[0]?.envContext, undefined);

		// 无内存 meta 时刷新恢复仍保留截图的 envContext，同图普通副本仍为空
		const loadedPair = await loadImages([captured.hash, plain.hash]);
		const encoded = await encodeImages(loadedPair);
		assert.equal(encoded.length, 2);
		assert.deepEqual(encoded[0]?.envContext, env);
		assert.equal("envContext" in encoded[1]!, false);

		// 移出环境文本后改为 staged-plain:cap-1，刷新恢复不复活环境信息
		const stripped = await loadImages(["staged-plain:cap-1"]);
		assert.equal(stripped.length, 1);
		assert.equal(stripped[0]?.envContext, undefined);
		assert.equal(stripped[0]?.captureId, "cap-1");

		// 服务端重启/清理返回 404 时显式丢弃而非静默降为普通图
		stagedAvailable = false;
		const expired = await loadImages(["staged:cap-1"]);
		assert.equal(expired.length, 0);

		// 内存 outbox meta API 仍能隔离同哈希普通附件的独立元数据
		setOutboxImageMeta("msg-1", [{ envContext: env }, undefined]);
		const withMeta = await loadImages([plain.hash, plain.hash], getOutboxImageMeta("msg-1"));
		assert.deepEqual(withMeta[0]?.envContext, env);
		assert.equal(withMeta[1]?.envContext, undefined);
		deleteOutboxImageMeta("msg-1");

		for (const img of [...reloadedPlain, ...loadedPair, ...stripped, ...withMeta, captured, plain]) {
			URL.revokeObjectURL(img.url);
		}
	} finally {
		globalThis.fetch = prevFetch;
		await releaseImageHolds([captured, plain]);
	}
});

test("浮窗移除环境文本后，插入草稿、刷新和发件箱发送始终保留移除意图", async (t) => {
	resetReferences();
	const envContext = { summaryText: "仅本地保留的环境文本" };
	const stripped = stripCaptureEnv({ id: "stripped", file: file("a"), envContext });
	const untouched = { id: "untouched", file: file("b"), envContext };
	const attached = [addStagedCaptureImage(stripped, 0), addStagedCaptureImage(untouched, 1)];
	const key = "cst-draft:s1:images";
	session.setItem(key, JSON.stringify(attached.map(({ hash }) => hash)));
	const hashes = parseImageHashes(session.getItem(key));

	let posted: unknown;
	const stagedReads: string[] = [];
	t.mock.method(globalThis, "fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
		const path = String(input);
		if (path === "/api/sessions/s1/messages" && init?.method === "POST") {
			posted = JSON.parse(String(init.body));
			return Response.json({ item: { id: "stripped-message", status: "pending", delivery: "queue" } });
		}
		const captureId = /^\/api\/capture\/(stripped|untouched)\/staged\?claimant=/.exec(path)?.[1];
		assert.ok(captureId, path);
		stagedReads.push(captureId);
		return Response.json({
			id: captureId,
			mimeType: "image/png",
			dataBase64: btoa(captureId === "stripped" ? "a" : "b"),
			envContext,
		});
	});

	try {
		assert.deepEqual(hashes, ["staged-plain:stripped", "staged:untouched"]);
		const reloaded = await loadImages(hashes);
		try {
			assert.equal(reloaded[0]?.envContext, undefined);
			assert.deepEqual(reloaded[1]?.envContext, envContext);
		} finally {
			for (const image of reloaded) URL.revokeObjectURL(image.url);
		}
		await sendOutboxMessage({
			id: "stripped-message",
			sessionId: "s1",
			text: "保留两张截图",
			serialized: "保留两张截图",
			fromHome: false,
			createdAt: 0,
			images: hashes,
			state: "sending",
			attempted: true,
		});
		assert.deepEqual(stagedReads, ["stripped", "untouched", "stripped", "untouched"]);
		assert.deepEqual(posted, {
			id: "stripped-message",
			text: "保留两张截图",
			delivery: "queue",
			images: [
				{ mimeType: "image/png", data: btoa("a") },
				{ mimeType: "image/png", data: btoa("b"), envContext },
			],
		});
	} finally {
		for (const image of attached) URL.revokeObjectURL(image.url);
	}
});
