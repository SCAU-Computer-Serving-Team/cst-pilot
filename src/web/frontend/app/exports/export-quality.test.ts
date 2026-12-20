import assert from "node:assert/strict";
import test from "node:test";
import { cacheSetting, invalidateSetting, loadSetting, subscribeSetting } from "../data/settings-resource-cache.ts";
import {
	buildExportRequestBody,
	CAPTURE_SETTINGS_PATH,
	clampPresetForFormat,
	type ExportQualityPreset,
	type GlobalCaptureExportDefaults,
	resolveGlobalExportDefaultPreset,
	shouldRefreshExportCaptureDefaults,
} from "./export-quality.ts";

test("导出默认画质解析与格式约束对齐服务端规则", () => {
	assert.equal(resolveGlobalExportDefaultPreset(undefined), undefined);
	assert.equal(
		resolveGlobalExportDefaultPreset({
			settings: { exportCompressEnabled: true, compression: { preset: "low" } },
		}),
		"low",
	);
	assert.equal(
		resolveGlobalExportDefaultPreset({
			settings: { exportCompressEnabled: false, compression: { preset: "low" } },
		}),
		"lossless",
	);
	assert.equal(clampPresetForFormat("html", "high"), undefined);
	assert.equal(clampPresetForFormat("jpeg", "lossless"), "high");
	assert.equal(clampPresetForFormat("png", "lossless"), "lossless");
});

test("导出请求沿用界面展示的有效画质，未加载默认时省略由服务端解析", () => {
	const base = {
		format: "png" as const,
		theme: "light" as const,
		includeThinking: false,
		includeTools: false,
	};
	assert.deepEqual(buildExportRequestBody(base, undefined, undefined), base);
	assert.deepEqual(buildExportRequestBody(base, undefined, "high"), {
		...base,
		compressionPreset: "high",
	});
	assert.deepEqual(buildExportRequestBody(base, "low", "high"), {
		...base,
		compressionPreset: "low",
	});
	assert.deepEqual(buildExportRequestBody({ ...base, format: "jpeg" }, undefined, "lossless"), {
		...base,
		format: "jpeg",
		compressionPreset: "high",
	});
	assert.deepEqual(buildExportRequestBody({ ...base, format: "html" }, "high", "low"), {
		...base,
		format: "html",
	});
});

test("跨标签页修改全局设置触发 settings_changed 后，共享缓存同步更新导出默认画质", async (t) => {
	const originalFetch = globalThis.fetch;
	let remote: GlobalCaptureExportDefaults = {
		settings: { exportCompressEnabled: true, compression: { preset: "medium" } },
	};
	globalThis.fetch = (async () =>
		new Response(JSON.stringify(remote), {
			status: 200,
			headers: { "content-type": "application/json" },
		})) as typeof fetch;
	t.after(() => {
		globalThis.fetch = originalFetch;
		invalidateSetting(CAPTURE_SETTINGS_PATH);
	});

	const seen: Array<ExportQualityPreset | undefined> = [];
	const unsub = subscribeSetting(CAPTURE_SETTINGS_PATH, (value) => {
		if (value !== undefined) {
			seen.push(resolveGlobalExportDefaultPreset(value as GlobalCaptureExportDefaults));
		}
	});
	t.after(unsub);

	invalidateSetting(CAPTURE_SETTINGS_PATH);
	await loadSetting<GlobalCaptureExportDefaults>(CAPTURE_SETTINGS_PATH);
	assert.equal(seen.at(-1), "medium");

	assert.equal(shouldRefreshExportCaptureDefaults("state", JSON.stringify({ type: "settings_changed" }), false), true);
	assert.equal(shouldRefreshExportCaptureDefaults("open", undefined, false), false);
	assert.equal(shouldRefreshExportCaptureDefaults("open", undefined, true), true);
	assert.equal(shouldRefreshExportCaptureDefaults("reset", undefined, false), true);

	remote = {
		settings: { exportCompressEnabled: false, compression: { preset: "low" } },
	};
	invalidateSetting(CAPTURE_SETTINGS_PATH);
	await loadSetting<GlobalCaptureExportDefaults>(CAPTURE_SETTINGS_PATH);
	assert.equal(seen.at(-1), "lossless");

	cacheSetting<GlobalCaptureExportDefaults>(CAPTURE_SETTINGS_PATH, {
		settings: { exportCompressEnabled: true, compression: { preset: "high" } },
	});
	assert.equal(seen.at(-1), "high");
});
