import assert from "node:assert/strict";
import { test } from "node:test";
import { formatAutoRetryBadge, presentError } from "./error-presenter.ts";

test("认证错误提供重新登录且保留技术详情", () => {
	const e = presentError('401 {"error":{"type":"authentication_error","message":"invalid api key"}}');
	assert.equal(e.kind, "auth");
	assert.equal(e.title, "登录已失效");
	assert.equal(e.description, "");
	assert.equal(e.action, "重新登录");
	assert.match(e.detail, /401/);
});

test("写失败、限流与网络错误分类，未知错误不伪造原因", () => {
	assert.equal(presentError("工具包目录无法写入，输入未被接受").kind, "storage");
	assert.equal(presentError("429 rate limit").kind, "rate");
	assert.equal(presentError("ResourceExhausted trace=abc403xyz").kind, "rate");
	assert.equal(presentError("upstream error trace=abc429xyz").kind, "general");
	assert.equal(presentError("403 Forbidden").kind, "auth");
	assert.equal(presentError("Failed to fetch").kind, "connection");
	const e = presentError("provider internal exception");
	assert.equal(e.kind, "general");
	assert.equal(e.detail, "provider internal exception");
});

test("会话占用与配置损坏给出对应恢复步骤", () => {
	const owned = presentError(
		"session_owned: 该会话正由另一端使用，请先关闭持有该会话的 TUI 或 Web 服务，再重新打开。",
	);
	assert.equal(owned.kind, "owner");
	assert.match(owned.description, /关闭.*TUI/);
	const config = presentError("configuration_unavailable: 设置文件无法读取，请检查 settings.json 后重试。");
	assert.equal(config.kind, "configuration");
	assert.match(config.description, /settings.json/);
	assert.equal(config.action, "重试");
});

test("Context-aware copy follows the canvas without claiming unconfirmed writes", () => {
	const storage = presentError("ENOSPC", { input: true });
	assert.equal(storage.title, "保存失败");
	assert.equal(storage.description, "输入已保留，请检查空间或权限。");
	assert.equal(presentError("ENOSPC").description, "请检查空间或权限。");
	const model = presentError("provider internal exception", { model: true });
	assert.equal(model.title, "请求失败");
	assert.equal(model.description, "消息已保存。");
	assert.equal(presentError("provider internal exception").title, "操作未完成");
	const connection = presentError("Failed to fetch");
	assert.equal(connection.title, "连接断开");
	assert.equal(connection.description, "正在重连，输入已保留。");
	const pending = presentError("Failed to fetch", { input: true });
	assert.equal(pending.title, "提交待确认");
	assert.match(pending.description, /恢复后重试核查提交/);
	assert.ok(!pending.description.includes("已保存"));
});

test("压缩状态保留具体原因，与失败和执行中状态分开", () => {
	const empty = presentError("当前没有可压缩的较早内容");
	assert.equal(empty.kind, "compaction");
	assert.equal(empty.title, "暂无可压缩内容");
	const done = presentError("会话已压缩，继续对话后可再次压缩");
	assert.equal(done.kind, "compaction");
	assert.equal(done.title, "会话已压缩");
	assert.equal(presentError("会话正在执行，请等待完成后再压缩").kind, "busy");
	assert.equal(presentError("操作未完成，请稍后重试").kind, "general");
});

test("压缩通知的悬停说明包含原因，兼容无需压缩的返回文案", () => {
	const done = presentError("会话已压缩，继续对话后可再次压缩");
	assert.match(done.description, /上次压缩后没有新增对话/);
	const empty = presentError("当前没有可压缩的较早内容");
	assert.match(empty.description, /保留近期原文/);
	assert.match(empty.description, /不足以分出/);
	const legacy = presentError("当前会话无需压缩");
	assert.equal(legacy.kind, "compaction");
	assert.equal(legacy.title, "暂时无法压缩");
	assert.match(legacy.description, /内容较少/);
	assert.match(legacy.description, /没有新增对话/);
	for (const error of [done, empty, legacy]) {
		assert.ok(!error.description.includes("检查设置"));
		assert.match(error.description, /继续对话/);
	}
});

test("详情遮蔽密钥，不将技术文本放主提示", () => {
	const e = presentError("500 apiKey=private-placeholder-token Authorization: Bearer example-secret");
	assert.ok(!e.title.includes("500"));
	assert.ok(!e.detail.includes("private-placeholder-token"));
	assert.ok(!e.detail.includes("example-secret"));
});

test("待发消息 ENOSPC 隐藏原始错误码并保留详情", () => {
	const out = presentError("Error: ENOSPC: no space left on device, write", { input: true });
	assert.equal(out.kind, "storage");
	assert.equal(out.title, "保存失败");
	assert.ok(!out.title.includes("ENOSPC"));
	assert.ok(!out.description.includes("ENOSPC"));
	assert.match(out.detail, /ENOSPC/);
});

test("图片预算与导出尺寸超限映射为直白中文引导", () => {
	const budget = presentError("图片总大小不能超过 12 MiB", { input: true });
	assert.equal(budget.title, "图片总大小不能超过 12 MiB");
	assert.match(budget.description, /保留当前文字草稿/);

	const tall = presentError("export_too_tall: document exceeds 100000px");
	assert.equal(tall.title, "导出内容过长");
	assert.match(tall.description, /HTML/);

	const large = presentError("export_too_large: payload exceeds 32 MiB");
	assert.equal(large.title, "导出体积超出上限");
	assert.match(large.description, /缩短当前分支/);

	const shellArg = presentError("`/shell` 不接受参数，请直接输入 `/shell` 打开内置 PowerShell 终端。", {
		input: true,
	});
	assert.equal(shellArg.title, "`/shell` 不接受参数，请直接输入 `/shell` 打开内置 PowerShell 终端。");
	assert.equal(shellArg.description, "已保留当前输入草稿。");

	const shellReceipt = presentError("无法确认内置 PowerShell 终端是否已打开。", { input: true });
	assert.equal(shellReceipt.title, "无法确认内置 PowerShell 终端是否已打开。");
});

test("自动重试期间展示倒计时与当前次数，结束后恢复终态文案", () => {
	const retry = {
		attempt: 2,
		maxAttempts: 3,
		delayMs: 4000,
		errorMessage: "HTTP 429: Resource exhausted",
		provider: "google-vertex",
		scheduledAt: 10_000,
		inFlight: false,
	};
	assert.equal(formatAutoRetryBadge(retry), "自动重试 2/3");
	const waiting = presentError("HTTP 429: Resource exhausted", {
		model: true,
		autoRetry: retry,
		nowMs: 11_200,
	});
	assert.equal(waiting.kind, "rate");
	assert.equal(waiting.title, "请求过于频繁");
	assert.equal(waiting.description, "将在 3s 后自动重试（第 2/3 次）。");

	const inFlight = presentError("Resource exhausted", {
		model: true,
		autoRetry: { ...retry, inFlight: true },
		nowMs: 15_000,
	});
	assert.equal(inFlight.kind, "rate");
	assert.equal(inFlight.description, "正在自动重试（第 2/3 次）。");

	const settled = presentError("HTTP 429: Resource exhausted", { model: true });
	assert.equal(settled.description, "请稍后重试或切换其他模型。");
});
