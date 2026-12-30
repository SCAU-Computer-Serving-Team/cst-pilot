import assert from "node:assert/strict";
import { test } from "node:test";
import {
	formatAutoRetryBadge,
	formatProviderDisplayName,
	presentError,
	sanitizeErrorDetail,
} from "./error-presenter.ts";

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
	const model = presentError("provider internal exception", { model: true, provider: "deepseek" });
	assert.equal(model.title, "DeepSeek 服务响应异常，请检查网络后重新发送。");
	assert.equal(model.description, "");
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

test("详情全面脱敏 ticket、appToken、Bearer、api_key 与 apiKey，不泄露凭据", () => {
	const raw =
		'500 url=http://127.0.0.1:8787/?ticket=tk-first-secret&foo=1&ticket=tk-second-secret appToken=app-tok-999 api_key="sk-under-1" apiKey=private-placeholder-token Authorization: Bearer example-secret';
	const e = presentError(raw);
	assert.ok(!e.title.includes("500"));
	for (const leaked of [
		"tk-first-secret",
		"tk-second-secret",
		"app-tok-999",
		"sk-under-1",
		"private-placeholder-token",
		"example-secret",
	]) {
		assert.ok(!e.detail.includes(leaked), `detail 泄露了凭据片段: ${leaked}`);
	}
	assert.match(e.detail, /\?ticket=\[已隐藏\]&foo=1&ticket=\[已隐藏\]/);
	assert.match(e.detail, /appToken=\[已隐藏\]/);
	assert.match(e.detail, /Bearer \[已隐藏\]/);
	assert.equal(sanitizeErrorDetail("?ticket=abc#frag"), "?ticket=[已隐藏]#frag");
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

	const shellArg = presentError("`/shell` 不接受参数，请直接输入 `/shell` 打开内置 Pwsh 7 终端。", {
		input: true,
	});
	assert.equal(shellArg.title, "`/shell` 不接受参数，请直接输入 `/shell` 打开内置 Pwsh 7 终端。");
	assert.equal(shellArg.description, "已保留当前输入草稿。");

	const shellReceipt = presentError("无法确认内置 Pwsh 7 终端是否已打开。", { input: true });
	assert.equal(shellReceipt.title, "无法确认内置 Pwsh 7 终端是否已打开。");

	const voiceConfig = presentError("配置读取失败", { input: true });
	assert.equal(voiceConfig.kind, "general");
	assert.equal(voiceConfig.title, "配置读取失败");
});

test("模型 3A 报错按提供商映射品牌名，并按具体故障类型输出标准中文句式", () => {
	assert.equal(formatProviderDisplayName("deepseek"), "DeepSeek");
	assert.equal(formatProviderDisplayName("openai"), "OpenAI");
	assert.equal(formatProviderDisplayName("anthropic"), "Anthropic");
	assert.equal(formatProviderDisplayName("google"), "Google");
	assert.equal(formatProviderDisplayName("cstoa"), "CSTOA");
	assert.equal(formatProviderDisplayName(undefined), "提供商");

	const auth = presentError("HTTP 401 invalid api key", { model: true, provider: "deepseek" });
	assert.equal(auth.kind, "auth");
	assert.equal(auth.title, "DeepSeek 凭据无效或已过期，请在「设置 · 提供商」更新后重试。");

	const rateEn = presentError("HTTP 429 Too Many Requests", { model: true, provider: "openai" });
	assert.equal(rateEn.kind, "rate");
	assert.equal(rateEn.title, "OpenAI 请求过于频繁，请稍后重试或切换其他模型。");

	const rateZh = presentError("请求过于频繁，请稍后再试", { model: true, provider: "anthropic" });
	assert.equal(rateZh.kind, "rate");
	assert.equal(rateZh.title, "Anthropic 请求过于频繁，请稍后重试或切换其他模型。");

	const quotaCstoa = presentError("HTTP 402 insufficient balance", { model: true, provider: "cstoa" });
	assert.equal(quotaCstoa.kind, "quota");
	assert.equal(quotaCstoa.title, "CSTOA 积分不足，请补充积分或切换其他模型后重试。");

	const quotaOther = presentError("402 Payment Required: insufficient credits", { model: true, provider: "deepseek" });
	assert.equal(quotaOther.kind, "quota");
	assert.equal(quotaOther.title, "DeepSeek 账户余额不足，请充值或切换其他模型后重试。");

	const notFound = presentError("HTTP 404 model_not_found", { model: true, provider: "google" });
	assert.equal(notFound.kind, "model");
	assert.equal(notFound.title, "Google 所选模型不存在或暂不可用，请切换其他模型后重试。");

	const ctx = presentError("maximum context length exceeded", { model: true, provider: "openai" });
	assert.equal(ctx.kind, "context");
	assert.equal(ctx.title, "OpenAI 当前对话超出上下文长度上限，请压缩上下文或新建对话后重试。");

	const safety = presentError("blocked by safety policy", { model: true, provider: "google" });
	assert.equal(safety.kind, "safety");
	assert.equal(safety.title, "Google 触发内容安全审核限制，请调整提问内容后重试。");

	const timeout = presentError("request timed out after 30s", { model: true, provider: "deepseek" });
	assert.equal(timeout.kind, "connection");
	assert.equal(timeout.title, "DeepSeek 请求超时，请检查网络连接或代理配置后重新发送。");

	const net = presentError("ECONNREFUSED proxy error", { model: true, provider: "openai" });
	assert.equal(net.kind, "connection");
	assert.equal(net.title, "OpenAI 网络连接异常，请检查网络或代理设置后重新发送。");

	const server5xx = presentError("HTTP 502 Bad Gateway", { model: true, provider: "anthropic" });
	assert.equal(server5xx.kind, "server");
	assert.equal(server5xx.title, "Anthropic 服务端或网关响应异常，请稍后重新发送。");

	const cleanZh = presentError("当前账号暂未开通该模型权限，请联系管理员处理。", { model: true, provider: "cstoa" });
	assert.equal(cleanZh.title, "当前账号暂未开通该模型权限，请联系管理员处理。");

	const fallback = presentError("unknown upstream failure", { model: true, provider: "deepseek" });
	assert.equal(fallback.title, "DeepSeek 服务响应异常，请检查网络后重新发送。");
	assert.ok(!fallback.title.includes("！"));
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
	assert.equal(waiting.title, "Google Vertex 请求过于频繁，将在 3s 后自动重试（第 2/3 次）。");
	assert.equal(waiting.description, "");

	const inFlight = presentError("Resource exhausted", {
		model: true,
		autoRetry: { ...retry, inFlight: true },
		nowMs: 15_000,
	});
	assert.equal(inFlight.kind, "rate");
	assert.equal(inFlight.title, "Google Vertex 请求过于频繁，正在自动重试（第 2/3 次）。");

	const settled = presentError("HTTP 429: Resource exhausted", { model: true, provider: "google-vertex" });
	assert.equal(settled.title, "Google Vertex 请求过于频繁，请稍后重试或切换其他模型。");
});

test("sanitizeErrorDetail 完整脱敏带引号分隔符凭据、Basic Auth、URL 用户信息与裸 JWT，中文标题同样不泄露凭据", () => {
	const jwt =
		"eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
	const raw = [
		`api_key="alpha&omega;tail"`,
		`secret='foo&bar;baz'`,
		"Authorization: Basic dXNlcjpwYXNzMTIz",
		"proxy https://alice:abc)def@example.com/v1",
		`jwt=${jwt}`,
	].join(" ");
	const detail = sanitizeErrorDetail(raw);
	for (const leaked of ["alpha", "omega", "tail", "foo", "bar", "baz", "dXNlcjpwYXNzMTIz", "alice", "abc)def", jwt]) {
		assert.ok(!detail.includes(leaked), `leaked ${leaked} in ${detail}`);
	}
	assert.ok(detail.includes('api_key="[已隐藏]"'));
	assert.ok(detail.includes("secret='[已隐藏]'"));
	assert.ok(detail.includes("Authorization: Basic [已隐藏]"));
	assert.ok(detail.includes("https://[已隐藏]@example.com/v1"));

	const inputPw = presentError("服务调用失败，password=example-secret-1", { input: true });
	assert.ok(!inputPw.title.includes("example-secret-1"));
	assert.ok(!inputPw.detail.includes("example-secret-1"));

	const modelSecret = presentError("配置异常导致模型不可用，secret=example-secret-2", {
		model: true,
		provider: "openai",
	});
	assert.ok(!modelSecret.title.includes("example-secret-2"));
	assert.ok(!modelSecret.detail.includes("example-secret-2"));

	const unclosedDouble = sanitizeErrorDetail('error: password="demo-secret-unclosed');
	assert.equal(unclosedDouble, 'error: password="[已隐藏]');
	const unclosedSingle = sanitizeErrorDetail("error: secret='demo-secret-single");
	assert.equal(unclosedSingle, "error: secret='[已隐藏]");
	const escapedQuote = sanitizeErrorDetail('api_key="a\\"b&c" tail');
	assert.equal(escapedQuote, 'api_key="[已隐藏]" tail');

	const t0 = performance.now();
	const redosProbe = sanitizeErrorDetail(`password="${"\\".repeat(80)}tail-secret`);
	const elapsed = performance.now() - t0;
	assert.equal(redosProbe, 'password="[已隐藏]');
	assert.ok(elapsed < 200, `expected linear redaction, took ${elapsed}ms`);

	const digestEscaped = sanitizeErrorDetail(
		'Authorization: Digest username="a\\"b", realm="r", response="digest-secret" ok',
	);
	assert.equal(digestEscaped, "Authorization: Digest [已隐藏] ok");
	const oauthNormal = sanitizeErrorDetail('Authorization: OAuth oauth_token="tok-1", oauth_signature="sig-2"');
	assert.equal(oauthNormal, "Authorization: OAuth [已隐藏]");

	const t1 = performance.now();
	const digestRedosProbe = sanitizeErrorDetail(`Authorization: Digest response="${"\\".repeat(2000)}tail-secret`);
	const digestElapsed = performance.now() - t1;
	assert.equal(digestRedosProbe, "Authorization: Digest [已隐藏]");
	assert.ok(digestElapsed < 200, `expected linear Digest redaction, took ${digestElapsed}ms`);
});
