import assert from "node:assert/strict";
import { test } from "node:test";
import type { ContentPart, Message } from "../data/web-state.ts";
import { mapTool } from "./map-tool.ts";

const call = (name: string, scope?: string): Extract<ContentPart, { type: "toolCall" }> => ({
	type: "toolCall",
	id: "tool-1",
	name,
	arguments: scope ? { scope } : {},
});
const result = (details: unknown, text = "原始内容", isError = false): Message =>
	({ role: "toolResult", timestamp: 1, content: [{ type: "text", text }], isError, details }) as Message;

const fixtures: [string, string | undefined, unknown, string][] = [
	["disk", "space", { space: [{ drive: "E:", freeGB: 64.9 }] }, "卷 E"],
	["disk", "usage", { usage: { root: "E:\\logs", topDirs: [{ path: "E:\\logs", sizeGB: 10 }] } }, "扫描根"],
	["driver", "problem", { problem: { devices: [], count: 0 } }, "本次没有结果"],
	[
		"eventlog",
		"recent",
		{ recent: { truncated: true, total: 12315, events: [{ provider: "WHEA", id: 17 }] } },
		"事件 ID",
	],
	["startup", undefined, { startup: { regItems: [{ name: "SecurityHealth", disabled: null }] } }, "注册表自启"],
	["ls", undefined, { totalChildren: 1, entries: [{ name: "cards.md", size: "11 KB" }] }, "直接子项"],
	[
		"source_check",
		undefined,
		{ artifact: { claims: [{ status: "unclear" }], sources: [{ title: "RFC", rank: 1 }] } },
		"主张判断",
	],
	["get_search_content", undefined, { nextOffset: 180, truncated: true }, "截断"],
	["read", undefined, undefined, "原始内容"],
];

for (const [name, scope, details, expected] of fixtures) {
	test(`${name}${scope ? ` ${scope}` : ""} preserves its mapped result`, () => {
		const view = mapTool(call(name, scope), result(details));
		assert.equal(view.status, "success");
		assert.match(JSON.stringify(view.blocks), new RegExp(expected));
	});
}

test("普通清单列表展示风险档、统计和废弃原因", () => {
	const view = mapTool(
		{ ...call("runbook"), arguments: { action: "list", includeDeprecated: true } },
		result({ runbook: { items: [{ title: "旧清单", level: "low", executedCount: 2, reason: "目录已变更" }] } }),
	);
	const fields = view.blocks.flatMap((block) => (block.kind === "fields" ? block.rows : []));
	assert.deepEqual(fields, [
		{ label: "标题", value: "旧清单" },
		{ label: "风险档", value: "low" },
		{ label: "已执行", value: "2" },
		{ label: "废弃原因", value: "目录已变更" },
	]);
});

test("diagnostic object lists use grouped field rows, while rankings stay compact", () => {
	const disk = mapTool(call("disk", "space"), result({ space: [{ drive: "C:", freeGB: 40, fileSystem: "NTFS" }] }));
	assert.deepEqual(
		disk.blocks.filter((block) => block.kind === "fields").map((block) => block.title),
		["卷 C:"],
	);
	assert.match(JSON.stringify(disk.blocks), /剩余/);
	const ranked = mapTool(call("sys", "proc"), result({ proc: { byCpu: [{ name: "node", cpuPct: 20 }] } }));
	assert.equal(
		ranked.blocks.some((block) => block.kind === "listing" && block.items[0]?.name === "node"),
		true,
	);
});

test("read image displays the image ahead of its absolute path", () => {
	const imageResult = result(undefined, "Read image file [image/png]");
	imageResult.content = [
		{ type: "text", text: "Read image file [image/png]" },
		{ type: "image", mimeType: "image/png", data: "AA==" },
	];
	const view = mapTool({ ...call("read"), arguments: { path: "E:\\tmp\\image.png" } }, imageResult);
	assert.equal(view.blocks[0].kind, "image");
	assert.equal(view.blocks[1].kind, "fields");
});

test("tool errors do not display structured success data", () => {
	const view = mapTool(call("disk", "health"), result({ smart: [{ Wear: 10 }] }, "SMART denied", true));
	assert.equal(view.status, "error");
	assert.equal(view.blocks.length, 1);
	assert.match(JSON.stringify(view.blocks), /SMART denied/);
});

test("degraded results retain useful data and warnings", () => {
	const view = mapTool(
		call("disk", "all"),
		result({ space: [{ drive: "C:", freeGB: 40 }], smart: null, smartNotice: "需要管理员权限", degraded: true }),
	);
	assert.equal(view.status, "degraded");
	assert.match(JSON.stringify(view.blocks), /需要管理员权限/);
	assert.match(JSON.stringify(view.blocks), /剩余/);
});

test("ls entries omit null pct and render a single unknown-size label without duplicating bytes", () => {
	const view = mapTool(
		call("ls"),
		result({
			path: "C:\\",
			totalChildren: 2,
			totalSize: "10.0 MB",
			method: "walk",
			entries: [
				{ name: "pagefile.sys", type: "file", bytes: 10485760, size: "10.0 MB", pct: null },
				{ name: "Documents and Settings", type: "unknown", bytes: null, size: null, pct: null },
			],
		}),
	);
	const listing = view.blocks.find((block) => block.kind === "listing");
	assert.ok(listing && listing.kind === "listing");
	assert.deepEqual(listing.items[0]?.metrics, [{ label: "大小", value: "10.0 MB" }]);
	assert.deepEqual(listing.items[1]?.metrics, [{ label: "大小", value: "大小未知" }]);
});

test("disk usage distinguishes clean native-walk and MFT fallback", () => {
	const clean = mapTool(
		call("disk", "usage"),
		result({
			usage: {
				method: "native-walk",
				root: "C:\\Users",
				totalGB: 12.5,
				truncated: false,
				topDirs: [{ path: "C:\\Users\\a", sizeGB: 12.5, pct: 100 }],
				notice: "原生并行目录遍历完成",
			},
		}),
	);
	assert.equal(clean.status, "success");
	assert.doesNotMatch(JSON.stringify(clean.blocks), /快速卷索引不可用/);

	const fallback = mapTool(
		call("disk", "usage"),
		result({
			usage: {
				method: "native-walk",
				root: "C:\\",
				totalGB: 20,
				degradedFrom: "native-mft: 权限不足",
				topDirs: [{ path: "C:\\Windows", sizeGB: 20, pct: 100 }],
			},
		}),
	);
	assert.match(JSON.stringify(fallback.blocks), /快速卷索引不可用/);
});

test("ffgrep maps skippedLargeFiles, skipped, match rows, and empty matches to Chinese labels", () => {
	const hit = mapTool(
		call("ffgrep"),
		result(
			{
				truncated: false,
				skipped: 2,
				skippedLargeFiles: 1,
				notice: "已跳过 1 个超过 10 MiB 的大文件",
				matches: [{ path: "src/main.rs", line: 12, text: "panic!", matched: true }],
			},
			"",
		),
	);
	const serialized = JSON.stringify(hit.blocks);
	assert.match(serialized, /已跳过/);
	assert.match(serialized, /跳过大文件/);
	assert.match(serialized, /行号/);
	assert.match(serialized, /命中行/);
	assert.doesNotMatch(serialized, /skippedLargeFiles/);

	const empty = mapTool(
		call("fffind"),
		result(
			{
				root: "*",
				scannedRoots: ["C:/", "D:/"],
				partialRoots: ["E:/"],
				skippedRoots: [{ root: "Z:/", reason: "network_drive_skipped" }],
				truncated: true,
				truncatedReason: "timeout",
				skipped: 0,
				method: "mft-index",
				matches: [],
			},
			"",
		),
	);
	const emptySerialized = JSON.stringify(empty.blocks);
	assert.match(emptySerialized, /匹配结果：本次没有结果/);
	assert.match(emptySerialized, /扫描卷/);
	assert.match(emptySerialized, /部分完成卷/);
	assert.match(emptySerialized, /跳过卷 · Z:\//);
	assert.match(emptySerialized, /网络映射盘已跳过/);
	assert.match(emptySerialized, /MFT 内存索引/);
	assert.match(emptySerialized, /截断原因/);
	assert.match(emptySerialized, /超时/);
	assert.doesNotMatch(emptySerialized, /scannedRoots/);
	assert.doesNotMatch(emptySerialized, /truncatedReason/);
	assert.doesNotMatch(emptySerialized, /network_drive_skipped/);
});

test("pwsh renders output once as text, joins loadedModules, hides data/output fields, and shows truncation notice", () => {
	const payload = mapTool(call("pwsh"), result({ data: { error: "diagnostic field" } }, ""));
	assert.equal(payload.status, "success");
	const failed = mapTool(
		call("pwsh"),
		result({ error: "blocked", errorKind: "blocked", rule: "A5", elapsedMs: 1 }, ""),
	);
	assert.equal(failed.status, "error");
	const empty = mapTool(
		call("pwsh"),
		result(
			{ output: "", outputTruncated: false, elapsedMs: 18 },
			'{"output":"","outputTruncated":false,"elapsedMs":18}',
		),
	);
	assert.equal(empty.status, "success");
	assert.deepEqual(empty.blocks, [{ kind: "text", id: "fallback", text: "结果为空" }]);
	const view = mapTool(
		{ ...call("pwsh"), arguments: { code: "Get-NetIPAddress | ConvertTo-Json -Compress" } },
		result(
			{
				output: '{"ip":"192.168.1.10"}',
				data: { ip: "192.168.1.10" },
				outputTruncated: true,
				truncatedBytes: 512,
				loadedModules: ["NetTCPIP", "DnsClient"],
				elapsedMs: 65,
			},
			'{"output":"{\\"ip\\":\\"192.168.1.10\\"}","outputTruncated":true}',
		),
	);
	assert.equal(view.status, "success");
	const textBlocks = view.blocks.filter((b) => b.kind === "text");
	assert.equal(textBlocks.length, 1);
	assert.equal(textBlocks[0].text, '{"ip":"192.168.1.10"}');
	const serialized = JSON.stringify(view.blocks);
	assert.match(serialized, /加载模块/);
	assert.match(serialized, /NetTCPIP、DnsClient/);
	assert.match(serialized, /省略字节/);
	assert.match(serialized, /结果已截断/);
	assert.doesNotMatch(serialized, /"label":"data"/);
	assert.doesNotMatch(serialized, /"label":"output"/);
});
