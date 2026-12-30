import assert from "node:assert/strict";
import { test } from "node:test";
import type { Message } from "../data/types.ts";
import { tokenizeJsLines } from "./codemode-highlight.ts";
import {
	canStartRunbookStep,
	collectDeprecatedRunbooks,
	mapSpecialTool,
	RunbookConfirmStack,
	runbookExecutionMatchesCard,
	runbookShellLabel,
	type SpecialToolCall,
	specialToolKind,
	unclaimedCodemodeImages,
} from "./special-tool-data.ts";

test("同一清单版本的不同卡片不共享执行状态", () => {
	const run = { entryId: "e1", toolCallId: "c1", runbookId: "rb", version: 1 };
	assert.equal(runbookExecutionMatchesCard(run, run), true);
	assert.equal(runbookExecutionMatchesCard(run, { ...run, toolCallId: "c2" }), false);
	assert.equal(runbookExecutionMatchesCard(run, { ...run, entryId: "e2" }), false);
	assert.equal(runbookExecutionMatchesCard(run, { ...run, runbookId: "another-plan" }), false);
	assert.equal(runbookExecutionMatchesCard(run, { ...run, version: run.version + 1 }), false);
	assert.equal(runbookExecutionMatchesCard({ ...run, entryId: undefined, toolCallId: undefined }, run), true);
});

test("Esc 按不同卡片上各步打开确认的顺序退栈", () => {
	const stack = new RunbookConfirmStack();
	const first = Symbol();
	const second = Symbol();
	stack.open(first, 0);
	stack.open(second, 2);
	stack.open(first, 1);
	assert.equal(stack.topStep(first), 1);
	assert.equal(stack.topStep(second), undefined);
	stack.close(first, 1);
	assert.equal(stack.topStep(second), 2);
	stack.close(second);
	assert.equal(stack.topStep(first), 0);
});

test("有嵌套调用时仍保留未关联的脚本附图", () => {
	const images = [
		{ mimeType: "image/png", data: "first" },
		{ mimeType: "image/png", data: "second" },
	];
	const call = {
		id: "read",
		name: "read",
		argsPreview: "",
		status: "ok" as const,
		durationMs: 1,
		detail: "",
		imageIndices: [0],
	};
	assert.deepEqual(unclaimedCodemodeImages(images, [call]), [{ idx: 1, img: images[1] }]);
});

test("BitLocker 实时复查失败顶层 operation.status === unknown 映射为结果未确认并展示原因", () => {
	const call = {
		type: "toolCall" as const,
		id: "bl-1",
		name: "bitlocker",
		arguments: { scope: "unlock", drive: "D:" },
	};
	const result: Message = {
		role: "toolResult",
		toolCallId: "bl-1",
		toolName: "bitlocker",
		content: "",
		timestamp: 100,
		details: {
			bitlocker: {
				scope: "status",
				operation: {
					status: "unknown",
					reason: "上次操作异常中断；实时查询失败，请重新查询。",
				},
				degraded: true,
			},
		},
	};
	const view = mapSpecialTool(call, result);
	assert.ok(view && view.kind === "bitlocker");
	assert.equal(view.status, "unknown");
	assert.equal(view.summary, "结果未确认");
	assert.equal(view.errors.includes("上次操作异常中断；实时查询失败，请重新查询。"), true);
	assert.equal(
		view.fields.some((f) => f.label === "说明" && f.value.includes("实时查询失败")),
		true,
	);
});

test("BitLocker 空卷列表在 degraded 状态下不误判为已解锁或已完全解密", () => {
	for (const scope of ["unlock", "decrypt"] as const) {
		const call = {
			type: "toolCall" as const,
			id: `bl-${scope}`,
			name: "bitlocker",
			arguments: { scope, drive: "D:" },
		};
		const result: Message = {
			role: "toolResult",
			toolCallId: `bl-${scope}`,
			toolName: "bitlocker",
			content: "",
			timestamp: 100,
			details: {
				bitlocker: {
					scope,
					volumes: [],
					degraded: true,
				},
			},
		};
		const view = mapSpecialTool(call, result);
		assert.ok(view && view.kind === "bitlocker");
		assert.equal(view.status, "degraded");
		assert.equal(view.summary, "部分状态缺失");
	}
});

const call = (name: string, args: Record<string, unknown> = {}): SpecialToolCall => ({
	type: "toolCall",
	id: "fixture",
	name,
	arguments: args,
});
const result = (details: unknown, isError = false): Message => ({
	role: "toolResult",
	content: [{ type: "text", text: JSON.stringify(details) }],
	timestamp: 1,
	details,
	isError,
});
test("概览保留零值，采集失败不显示已采集", () => {
	const c = call("sys");
	const v = mapSpecialTool(
		c,
		result({ overview: { cpuTotalPct: 0, mem: { usedPct: 0, totalMB: 32768, usedMB: 0 } } }),
	);
	assert.equal(v?.kind, "sys-overview");
	if (v?.kind === "sys-overview") {
		assert.equal(v.cpu, 0);
		assert.equal(v.memory, 0);
		assert.equal(v.capacity, "0 / 32 GB");
	}
	assert.equal(mapSpecialTool(c, result({ error: "失败" }, true))?.summary, "采集失败");
	assert.equal(
		mapSpecialTool(
			c,
			result({ overview: { degraded: true, collectionErrors: [{ source: "mem", code: 5, message: "不可用" }] } }),
		)?.status,
		"degraded",
	);
});
test("检索零结果成功，部分、全部失败和空错误文本分别处理", () => {
	const c = call("web_search", { queries: ["one", "two"] });
	assert.equal(mapSpecialTool(c, result({ successfulQueries: 2, queryCount: 2, totalResults: 0 }))?.status, "success");
	assert.equal(mapSpecialTool(c, result({ successfulQueries: 1, queryCount: 2 }))?.status, "degraded");
	assert.equal(mapSpecialTool(c, result({ successfulQueries: 0, queryCount: 2 }))?.status, "error");
	assert.equal(mapSpecialTool(c, result({ error: "service unavailable" }))?.status, "error");
});
test("三档清单共用组件，失败无文件链接，历史命令来自调用", () => {
	for (const level of ["safe", "low", "confirm"]) {
		const c = call("runbook", {
			title: "测试",
			level,
			items: [{ shell: "cmd", admin: true, summary: "说明", command: "echo historical" }],
		});
		const v = mapSpecialTool(
			c,
			result({ runbook: { name: "a.txt", file: "E:/outbox/a.txt", levelLabel: level, items: 1 } }),
		);
		if (v?.kind === "runbook") {
			assert.equal(v.commands[0]?.command, "echo historical");
			assert.equal(v.delivery?.level, level);
		}
		const failed = mapSpecialTool(c, result({ error: "readonly" }, true));
		assert.equal(failed?.status, "error");
		assert.equal(failed?.kind === "runbook" && failed.delivery, undefined);
	}
});
test("清单以结果中的标题和命令为准，调用缺参也能恢复", () => {
	const commands = [{ shell: "powershell", admin: false, summary: "输出新内容", command: "Write-Output latest" }];
	const v = mapSpecialTool(
		call("runbook", { title: "旧标题", items: [{ command: "stale" }] }),
		result({ runbook: { title: "修订后清单", commands, file: "E:/outbox/a.txt", items: 1 } }),
	);
	assert.equal(v?.title, "修订后清单");
	assert.deepEqual(v?.kind === "runbook" && v.commands, commands);
	const restored = mapSpecialTool(call("runbook"), result({ runbook: { title: "修订后清单", commands } }));
	assert.deepEqual(restored?.kind === "runbook" && restored.commands, commands);
});
test("命令卡文本结果也能独立恢复", () => {
	const commands = [{ shell: "cmd", admin: false, summary: "说明", command: "echo restored" }];
	for (const [action, file, expected] of [
		["planned", undefined, "方案已保存"],
		["delivered", "E:/outbox/plan.txt", "已生成"],
	] as const) {
		const details = {
			runbook: {
				title: "新方案",
				version: 2,
				levelLabel: "安全",
				commands,
				items: 1,
				action,
				...(file ? { file } : {}),
			},
		};
		const message = result(details);
		delete message.details;
		const view = mapSpecialTool(call("runbook"), message);
		assert.equal(view?.kind, "runbook");
		if (view?.kind !== "runbook") throw new Error("命令卡缺失");
		assert.deepEqual(view.commands, commands);
		assert.equal(view.summary, expected);
	}
});

test("清单映射执行策略、本机校验与环境可用标记", () => {
	const commands = [
		{ shell: "powershell", admin: true, summary: "清空回收站", command: "Clear-RecycleBin -Force" },
		{ shell: "cmd", admin: false, summary: "查看 IP", command: "ipconfig /all" },
	];
	const view = mapSpecialTool(
		call("runbook"),
		result({
			runbook: {
				runbookId: "rb-1",
				title: "系统清理",
				version: 1,
				level: "low",
				levelLabel: "低风险",
				action: "planned",
				commands,
				items: 2,
				machineMatched: false,
				execAvailable: true,
				stepPolicies: [
					{ executable: true, requiresConfirm: true },
					{ executable: false, requiresConfirm: false },
				],
			},
		}),
	);
	assert.equal(view?.kind, "runbook");
	if (view?.kind !== "runbook") throw new Error("命令卡缺失");
	assert.equal(view.runbookId, "rb-1");
	const ready = { ...view, machineMatched: true };
	assert.equal(canStartRunbookStep(ready, 0), true);
	assert.equal(canStartRunbookStep(ready, 1), false);
	assert.equal(canStartRunbookStep({ ...ready, legacyEngine: true }, 0), false);
	assert.equal(canStartRunbookStep({ ...ready, execAvailable: false }, 0), false);
	assert.equal(canStartRunbookStep({ ...ready, execDisabled: true }, 0), false);
	assert.equal(canStartRunbookStep(view, 0), false);
	assert.equal(runbookShellLabel("powershell", true), "Windows PowerShell 5.1");
	assert.equal(runbookShellLabel("pwsh"), "内置 Pwsh 7");
	assert.equal(runbookShellLabel("cmd", true), "cmd");
	assert.equal(view.machineMatched, false);
	assert.equal(view.execAvailable, true);
	assert.deepEqual(view.stepPolicies, [
		{ executable: true, requiresConfirm: true, blockedReason: undefined },
		{ executable: false, requiresConfirm: false, blockedReason: undefined },
	]);

	// 缺省字段按 fail-closed 收敛：未提供 machineMatched / execAvailable 或 shell 缺失时默认不可直接运行
	const fallback = mapSpecialTool(
		call("runbook"),
		result({
			runbook: {
				title: "旧记录",
				level: "safe",
				commands: [{ shell: "", admin: false, summary: "未知环境", command: "echo hi" }],
			},
		}),
	);
	assert.ok(fallback && fallback.kind === "runbook");
	assert.equal(fallback.machineMatched, false);
	assert.equal(fallback.execAvailable, false);
	assert.equal(fallback.execDisabled, undefined);
	assert.equal(fallback.stepPolicies[0]?.executable, false);

	const disabled = mapSpecialTool(
		call("runbook"),
		result({
			runbook: {
				title: "禁用执行",
				level: "safe",
				machineMatched: true,
				execAvailable: false,
				execDisabled: true,
				commands: [{ shell: "powershell", admin: false, summary: "输出", command: "Write-Output hi" }],
				stepPolicies: [{ executable: false, requiresConfirm: false }],
			},
		}),
	);
	assert.ok(disabled && disabled.kind === "runbook");
	assert.equal(disabled.execAvailable, false);
	assert.equal(disabled.execDisabled, true);
	assert.equal(disabled.stepPolicies[0]?.executable, false);

	assert.equal(specialToolKind(call("runbook")), "runbook");
	assert.equal(specialToolKind(call("runbook", { action: "plan" })), "runbook");
	assert.equal(specialToolKind(call("runbook", { action: "deprecate" })), undefined);
	assert.equal(specialToolKind(call("runbook", { action: "list" })), undefined);
	assert.equal(specialToolKind(call("runbook", { action: "export" })), undefined);

	assert.equal(specialToolKind(call("runbook", { action: null })), undefined);
});

test("废弃仅匹配本分支内的成功调用，重复废弃使用最新原因", () => {
	const depCall: Message = {
		role: "assistant",
		timestamp: 1,
		content: [call("runbook", { action: "deprecate" })],
	};
	const depResult = (runbookId: string, reason?: string): Message => ({
		...result({ runbook: { action: "deprecated", runbookId, reason } }),
		toolName: "runbook",
		toolCallId: call("runbook").id,
	});
	const orphan = depResult("orphan", "不应显示");
	const paired = depResult("rb-old", "目录权限已变更");
	assert.deepEqual(collectDeprecatedRunbooks([{ message: orphan }, { message: depCall }, { message: paired }]), {
		"rb-old": "目录权限已变更",
	});
	assert.deepEqual(
		collectDeprecatedRunbooks([{ message: depCall }, { message: depResult("rb-old") }], {
			"rb-old": "旧原因",
			"rb-snap": null,
		}),
		{ "rb-snap": undefined, "rb-old": undefined },
	);
});

test("BitLocker 请求、实际状态、取消与复查缺失独立映射", () => {
	const c = call("bitlocker", { scope: "unlock", drive: "D:" });
	const v = (operation: string, lockStatus: number | null = 0, extra = {}) =>
		result({
			bitlocker: {
				volumes: [
					{
						volumeId: "v",
						drive: "D:",
						conversionStatus: 1,
						lockStatus,
						operation: { status: operation, reason: "fixture" },
						...extra,
					},
				],
			},
		});
	assert.equal(mapSpecialTool(c, v("accepted"))?.summary, "已解锁");
	assert.equal(mapSpecialTool(c, v("cancelled", 1))?.status, "cancelled");
	assert.equal(mapSpecialTool(c, v("rejected", 1))?.status, "error");
	assert.equal(mapSpecialTool(c, v("unknown", null))?.status, "unknown");
	const failed = mapSpecialTool(
		c,
		v("accepted", null, { collectionErrors: [{ source: "GetLockStatus", code: 5, message: "不可用" }] }),
	);
	assert.equal(failed?.status, "degraded");
	assert.ok(failed?.errors[0]?.includes("0x00000005"));
});
test("缺失主要读数保持降级，盘符展示规范且无效参数不回显", () => {
	assert.equal(
		mapSpecialTool(call("sys"), result({ overview: { cpuTotalPct: null, mem: null } }))?.status,
		"degraded",
	);
	assert.equal(mapSpecialTool(call("bitlocker", { scope: "unlock", drive: "d" }))?.title, "解锁 D:");
	assert.equal(mapSpecialTool(call("bitlocker", { scope: "unlock", drive: "invalid" }))?.title, "解锁 目标待确定");
});
test("运行文案读取真实工具阶段，不推断卷转换进度", () => {
	const c = call("bitlocker", { scope: "unlock", drive: "D:" });
	c.execution = { startedAt: 1, stage: "正在解锁并复查状态" };
	assert.equal(mapSpecialTool(c, undefined, true)?.summary, "解锁中");
	c.execution.stage = "unknown";
	assert.equal(mapSpecialTool(c, undefined, true)?.summary, "执行中");
});
test("无结构化检索结果保留原文并提示状态未确认", () => {
	const v = mapSpecialTool(call("web_search", { query: "fixture" }), {
		role: "toolResult",
		content: "原始检索返回",
		timestamp: 1,
	});
	assert.equal(v?.status, "degraded");
	assert.equal(v?.raw, "原始检索返回");
	assert.equal(v?.kind === "web-search" && v.unstructured, true);
	const failed = mapSpecialTool(call("web_search"), result({ error: { status: 429, description: "quota" } }));
	assert.ok(failed?.errors[0]?.includes("quota"));
});
test("批量取消不能因已有解密任务或跳过项变成成功", () => {
	const c = call("bitlocker", { scope: "decrypt" });
	const volume = (id: string, operation: string, conversionStatus: number) => ({
		volumeId: id,
		drive: id,
		lockStatus: 0,
		conversionStatus,
		operation: { status: operation },
	});
	const cancelled = mapSpecialTool(
		c,
		result({
			bitlocker: { volumes: [volume("D:", "cancelled", 1), volume("E:", "skipped", 3), volume("F:", "skipped", 0)] },
		}),
	);
	assert.equal(cancelled?.status, "cancelled");
	const partial = mapSpecialTool(
		c,
		result({ bitlocker: { volumes: [volume("D:", "accepted", 3), volume("E:", "cancelled", 1)] } }),
	);
	assert.equal(partial?.status, "degraded");
	assert.match(partial?.summary ?? "", /取消/);
});
test("解密比例为零不能代替完全解密状态", () => {
	const c = call("bitlocker", { scope: "decrypt" });
	const r = (conversionStatus: number) =>
		result({
			bitlocker: {
				volumes: [
					{
						volumeId: "v",
						drive: "D:",
						conversionStatus,
						lockStatus: 0,
						encryptionPercentage: 0,
						operation: { status: "accepted" },
					},
				],
			},
		});
	assert.equal(mapSpecialTool(c, r(3))?.summary, "解密中");
	assert.equal(mapSpecialTool(c, r(0))?.summary, "已完全解密");
});

test("codemode 覆盖流式生成、partialDetails 执行、部分失败与图片索引投影", () => {
	assert.equal(specialToolKind(call("codemode", { code: "return 1;" })), "codemode");

	const streamingCall = call("codemode", { code: "// 统计事件日志\nconst r = await tools.sys({});" });
	const pending = mapSpecialTool(streamingCall, undefined, true);
	assert.ok(pending && pending.kind === "codemode");
	assert.equal(pending.status, "pending");
	assert.equal(pending.summary, "生成中");
	assert.equal(pending.title, "统计事件日志");
	assert.equal(pending.streamingCode, true);

	const runningCall: SpecialToolCall = {
		...streamingCall,
		execution: {
			startedAt: 1000,
			partialDetails: {
				title: "统计事件日志",
				lineCount: 2,
				calls: [{ id: "n1", name: "sys", argsPreview: "{}", status: "running" }],
			},
		},
	};
	const running = mapSpecialTool(runningCall, undefined, true);
	assert.ok(running && running.kind === "codemode");
	assert.equal(running.status, "running");
	assert.equal(running.summary, "运行中");
	assert.equal(running.calls.length, 1);
	assert.equal(running.calls[0]?.status, "running");

	const degradedResult: Message = {
		role: "toolResult",
		timestamp: 2000,
		content: [
			{ type: "text", text: "summary" },
			{ type: "image", mimeType: "image/png", data: "iVBORw0KGgo=" },
		],
		details: {
			title: "统计事件日志",
			lineCount: 2,
			elapsedMs: 1100,
			imageCount: 1,
			calls: [
				{ id: "n1", name: "read", argsPreview: "a.png", status: "ok", durationMs: 40, imageIndices: [0] },
				{ id: "n2", name: "read", argsPreview: "secret", status: "error", durationMs: 5, detail: "PathGuard 拒绝" },
			],
		},
	};
	const degraded = mapSpecialTool(streamingCall, degradedResult, false);
	assert.ok(degraded && degraded.kind === "codemode");
	assert.equal(degraded.status, "degraded");
	assert.equal(degraded.summary, "部分失败");
	assert.equal(degraded.images.length, 1);
	assert.deepEqual(degraded.calls[0]?.imageIndices, [0]);
});

test("tokenizeJsLines 跨行注释保持配色且流式追加时前序行偏移键稳定", () => {
	const prefix = "/* 第一行\n第二行 */\nconst n = 1;";
	const lines1 = tokenizeJsLines(prefix);
	assert.equal(lines1.length, 3);
	assert.equal(lines1[0]?.tokens[0]?.kind, "comment");
	assert.equal(lines1[1]?.tokens[0]?.kind, "comment");
	assert.equal(lines1[2]?.tokens[0]?.kind, "keyword");

	const extended = `${prefix}\nreturn n;`;
	const lines2 = tokenizeJsLines(extended);
	assert.equal(lines2.length, 4);
	assert.deepEqual(
		lines2.slice(0, 3).map((l) => l.offset),
		lines1.map((l) => l.offset),
	);

	const opLines = tokenizeJsLines("const fn = (a, b) => (a || b) && (a | b);");
	const operators = opLines[0]!.tokens.filter((t) => t.kind === "operator").map((t) => t.text);
	assert.deepEqual(operators, ["=>", "||", "&&", "|", ";"]);
});

test("整机概览成功态统一显示已采集，BitLocker 空卷成功回包转未确认", () => {
	const sysCall = call("sys");
	const sysRes = result({ overview: { cpuTotalPct: 42, mem: { usedPct: 50, totalMB: 16384, usedMB: 8192 } } });
	assert.equal(mapSpecialTool(sysCall, sysRes, true)?.summary, "已采集");
	assert.equal(mapSpecialTool(sysCall, sysRes, false)?.summary, "已采集");

	const blCall = call("bitlocker", { scope: "unlock", drive: "D:" });
	const blEmpty = result({ bitlocker: { scope: "unlock", volumes: [] } });
	const blView = mapSpecialTool(blCall, blEmpty, false);
	assert.equal(blView?.status, "unknown");
	assert.equal(blView?.summary, "结果未确认");
});
