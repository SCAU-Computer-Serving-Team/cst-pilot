import type { ContentPart, Message } from "../data/web-state";
import { titles } from "./tool-titles.ts";

type Call = Extract<ContentPart, { type: "toolCall" }>;
type NoticeStatus = "default" | "warning" | "danger";
export type Block =
	| { kind: "fields"; id: string; title?: string; rows: { label: string; value: string }[] }
	| { kind: "listing"; id: string; items: { name: string; metrics: { label: string; value: string }[] }[] }
	| { kind: "text"; id: string; text: string }
	| { kind: "image"; id: string; mimeType: string; data: string }
	| { kind: "notice"; id: string; text: string; status: NoticeStatus }
	| { kind: "commands"; id: string; items: { shell: string; summary: string; command: string; admin: boolean }[] };
export type CardView = { status: "success" | "error" | "degraded"; blocks: Block[]; raw: string };

const record = (value: unknown): Record<string, unknown> | undefined =>
	value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : undefined;
const words = (value: unknown): string =>
	value == null
		? "未知"
		: typeof value === "string"
			? value
			: typeof value === "object"
				? JSON.stringify(value)
				: String(value);
const booleans: Record<string, [string, string]> = {
	disabled: ["已禁用", "未禁用"],
	fetched: ["已取得正文", "未取得正文"],
	hasMore: ["有", "无"],
	admin: ["是", "否"],
	physical: ["是", "否"],
	found: ["是", "否"],
	truncated: ["是", "否"],
};
const exactSuffixes: Record<string, string> = { n: " 次", files: " 个", hours: " 小时", pct: "%", C: " °C", W: " W" };
const endSuffixes: [string, string][] = [
	["Pct", "%"],
	["KBs", " KB/s"],
	["MBs", " MB/s"],
	["GBs", " GB/s"],
	["Sec", " 秒"],
	["MB", " MB"],
	["GB", " GB"],
];
const truncatedReasons: Record<string, string> = {
	timeout: "超时",
	read_budget: "读取预算上限",
	visited_limit: "遍历条目上限",
	output_bytes: "输出体积上限",
	limit: "结果条数上限",
	line_limit: "长行上限",
};
const kindLabels: Record<string, string> = { file: "文件", dir: "目录" };
const skipReasons: Record<string, string> = {
	network_drive_skipped: "网络映射盘已跳过",
	cdrom_skipped: "光驱已跳过",
	not_ready: "卷未就绪",
	locked: "卷已锁定",
	access_denied: "无权限访问",
	duplicate_volume_alias: "重复卷别名已跳过",
	unsupported_drive_type: "不支持的驱动器类型",
	timeout: "探活超时",
	unavailable: "卷不可用",
};
const methodLabels: Record<string, string> = {
	"mft-index": "MFT 内存索引",
	"native-walk": "原生并行遍历",
	mixed: "混合引擎",
};
const indexStatusLabels: Record<string, string> = {
	"cold-built": "冷建完成",
	"usn-synced": "USN 增量同步",
};
const measure = (key: string, value: unknown): string => {
	if (key in booleans) {
		const [yes, no] = booleans[key];
		return value == null ? "状态未知" : value ? yes : no;
	}
	if (typeof value === "string") {
		if (key === "truncatedReason") return truncatedReasons[value] ?? value;
		if (key === "kind") return kindLabels[value] ?? value;
		if (key === "reason") return skipReasons[value] ?? value;
		if (key === "method") return methodLabels[value] ?? value;
		if (value in indexStatusLabels) return indexStatusLabels[value];
	}
	if (value == null) return "未知";
	if (typeof value === "boolean") return value ? "是" : "否";
	const suffix = exactSuffixes[key] ?? endSuffixes.find(([end]) => key.endsWith(end))?.[1] ?? "";
	return `${words(value)}${suffix}`;
};

// 数组以排行组呈现；其余对象数组按每项一组概览组呈现。
const rankings = new Set([
	"topDirs",
	"topFiles",
	"extAgg",
	"staleFiles",
	"byCpu",
	"byMem",
	"disks",
	"byIo",
	"byGpuPct",
	"byDedicatedMB",
	"counts",
	"entries",
	"sources",
]);
const joinParts = (parts: unknown[], fallback: string) => {
	const text = parts
		.filter((part) => part != null && part !== "")
		.map(words)
		.join(" · ");
	return text || fallback;
};
const firstOf = (parts: unknown[], fallback: string) => {
	const value = parts.find((part) => part != null && part !== "");
	return value == null ? fallback : words(value);
};
// 画布给这些重复组单独加了分组标题，其余重复组不渲染标题。
const groupHeadings: Record<string, (entry: Record<string, unknown>, index: number) => string> = {
	space: (entry, index) => `卷 ${firstOf([entry.drive], String(index + 1))}`,
	volumes: (entry, index) => `卷 ${firstOf([entry.drive], String(index + 1))}`,
	physicalDisks: (_, index) => `物理盘 · ${index + 1}`,
	smart: (_, index) => `SMART 状态 · ${index + 1}`,
	devices: (_, index) => `设备 · ${index + 1}`,
	removable: (_, index) => `可移动设备 · ${index + 1}`,
	regItems: (entry, index) => `注册表自启 · ${firstOf([entry.name], String(index + 1))}`,
	startupFolders: (entry, index) => `启动文件夹 · ${firstOf([entry.scope], String(index + 1))}`,
	services: (entry, index) => `自启服务 · ${firstOf([entry.display, entry.name], String(index + 1))}`,
	events: (entry, index) => joinParts([entry.time, entry.logName], `事件 · ${index + 1}`),
	claims: (_, index) => `主张判断 · ${index + 1}`,
	pagefile: (entry, index) => `页面文件 · ${firstOf([entry.name], String(index + 1))}`,
	thermalZones: (entry, index) => `热区 · ${firstOf([entry.zone], String(index + 1))}`,
	adapterMemory: (entry, index) => `适配器显存 · ${firstOf([entry.adapter], String(index + 1))}`,
	drivers: (entry, index) => `驱动 · ${firstOf([entry.device], String(index + 1))}`,
	skippedRoots: (entry, index) => `跳过卷 · ${firstOf([entry.root], String(index + 1))}`,
};
// 这些键缺值时不出字段行（画布用提示条或什么都不显示）。
const nullableKeys = new Set([
	"smart",
	"nvidia",
	"mem",
	"pool",
	"machine",
	"uptime",
	"frequency",
	"stats",
	"truncation",
	"omitted",
	"counts",
	"events",
	"devices",
	"removable",
	"entries",
]);
// 这些键在画布上渲染成提示条，不进字段行。
const noticeKeys = new Set([
	"notice",
	"infoNotice",
	"smartNotice",
	"degradedFrom",
	"error",
	"collectionErrors",
	"counterErrors",
	"smartErrors",
	"degraded",
	"outputTruncated",
	"truncated",
	"unreadable",
	"truncation",
	"omitted",
	"stats",
	"elapsedMs",
]);
// 画布未展示的原始字段。
const hiddenKeys: Record<string, Set<string>> = {
	eventlog: new Set(["level", "found", "time", "logName"]),
	disk: new Set(["evt"]),
	read: new Set(["content", "path"]),
	fetch_content: new Set(["responseId"]),
	web_fetch: new Set(["responseId"]),
	get_search_content: new Set(["responseId", "content"]),
	pwsh: new Set(["output", "data"]),
};
// 同名字段在不同工具里的叫法。
const toolTitles: Record<string, Record<string, string>> = {
	runbook: { level: "风险档", reason: "废弃原因" },
	get_search_content: {
		type: "结果类型",
		offset: "当前偏移",
		returnedChars: "返回字符",
		returnedCharacters: "返回字符",
		totalCharacters: "总字符",
		nextOffset: "下一偏移",
	},
	eventlog: { machine: "机器" },
};
// 排行行的指标不展示这些字段（画布只列表名与关键指标）。
const metricSkips = new Set(["type", "pid", "engtypes"]);
const nameKeys = [
	"name",
	"path",
	"drive",
	"title",
	"provider",
	"disk",
	"ext",
	"zone",
	"scope",
	"FriendlyName",
	"display",
	"label",
];
const diagnostics = new Set(["disk", "sys", "driver", "eventlog", "startup", "ls", "bitlocker"]);
const textTools = new Set(["read", "ffgrep", "fffind", "web_fetch", "fetch_content", "get_search_content", "pwsh"]);

export function mapTool(call: Call, result: Message): CardView {
	const raw =
		typeof result.content === "string"
			? result.content
			: result.content
					.filter((part) => part.type === "text")
					.map((part) => part.text)
					.join("\n");
	const images =
		typeof result.content === "string"
			? []
			: result.content.filter((part): part is Extract<ContentPart, { type: "image" }> => part.type === "image");
	const detail = record((result as Message & { details?: unknown }).details);
	const scope =
		typeof call.arguments.scope === "string"
			? call.arguments.scope
			: ({ sys: "overview", driver: "problem", eventlog: "recent" } as Record<string, string>)[call.name];
	const nested =
		detail && call.name === "bitlocker"
			? record(detail.bitlocker)
			: detail && call.name === "runbook"
				? record(detail.runbook)
				: scope && detail
					? record(detail[scope])
					: undefined;
	const source = (diagnostics.has(call.name) || call.name === "runbook") && nested ? nested : detail;
	const isNonEmptyError = (value: unknown): boolean => {
		if (Array.isArray(value)) return value.length > 0;
		const obj = record(value);
		return obj ? Object.keys(obj).length > 0 : Boolean(value);
	};
	const hasUsefulData = source && Object.entries(source).some(([key, value]) => !noticeKeys.has(key) && value != null);
	const hasError = !!(detail?.error || source?.error);
	const partialError =
		(!!source &&
			Object.entries(source).some(
				([key, value]) => !(call.name === "pwsh" && key === "data") && !!record(value)?.error,
			)) ||
		isNonEmptyError(source?.degradedFrom) ||
		isNonEmptyError(source?.collectionErrors) ||
		isNonEmptyError(source?.smartErrors) ||
		isNonEmptyError(source?.counterErrors);
	const partiallySearched =
		typeof detail?.successfulQueries === "number" &&
		typeof detail?.queryCount === "number" &&
		detail.successfulQueries < detail.queryCount;
	const status: CardView["status"] =
		result.isError || (hasError && (call.name === "pwsh" || !hasUsefulData))
			? "error"
			: hasError ||
					partialError ||
					partiallySearched ||
					source?.degraded ||
					detail?.degraded ||
					(typeof detail?.successful === "number" &&
						typeof detail?.urlCount === "number" &&
						detail.successful < detail.urlCount)
				? "degraded"
				: "success";

	const blocks: Block[] = [];
	const scopeTitles = call.name === "disk" && scope === "usage" ? { totalGB: "总大小" } : {};
	const label = (key: string) =>
		toolTitles[call.name]?.[key] ?? scopeTitles[key as keyof typeof scopeTitles] ?? titles[key] ?? key;
	const push = (block: Block) => blocks.push(block);
	const notice = (id: string, text: string, status: NoticeStatus) => push({ kind: "notice", id, text, status });

	// 提示条：直接用工具返回的原文，不加键名前缀。
	const degradedText = (value: unknown) => `快速卷索引不可用，已回退为目录遍历统计（${words(value)}）。`;
	const errorText = (key: string, value: unknown) => {
		const list = Array.isArray(value) ? value : [value];
		return list.map((item) => {
			const entry = record(item);
			const body = entry ? (entry.error ?? entry.message ?? entry.msg ?? entry) : item;
			const scopeText = entry ? (entry.deviceId ?? entry.name ?? entry.provider) : undefined;
			return `${label(key)}：${scopeText == null ? "" : `${words(scopeText)} · `}${words(body)}`;
		});
	};
	const omittedText = (value: Record<string, unknown>) =>
		`${[
			words(value.note),
			value.count != null ? `已省略 ${words(value.count)} 项` : "",
			value.size != null ? `合计 ${words(value.size)}` : "",
			value.unknownCount ? `其中 ${words(value.unknownCount)} 项大小未知` : "",
		]
			.filter(Boolean)
			.join("，")
			.replace("，已省略", "。已省略")}。`;
	const truncationText = (value: Record<string, unknown>) =>
		`${words(value.truncatedBy === "lines" ? "行" : value.truncatedBy)}数超出上限，输出 ${words(value.outputLines)} / ${words(value.totalLines)}。`;
	const pushNotices = (data: Record<string, unknown> | undefined) => {
		if (!data) return;
		const at = blocks.length;
		if (data.degradedFrom != null) notice(`degraded-${at}`, degradedText(data.degradedFrom), "warning");
		for (const key of [
			"smartNotice",
			"infoNotice",
			"notice",
			"outputNotice",
			"truncation",
			"omitted",
			"collectionErrors",
			"counterErrors",
			"smartErrors",
		]) {
			const value = data[key];
			if (value == null) continue;
			if (key === "truncation" && !record(value)?.truncated) continue;
			if (key === "omitted") {
				if (record(value)) notice(`omitted-${at}`, omittedText(record(value)!), "default");
				continue;
			}
			if (key === "truncation") {
				notice(`truncation-${at}`, truncationText(record(value)!), "warning");
				continue;
			}
			if (key === "collectionErrors" || key === "counterErrors" || key === "smartErrors") {
				if (!isNonEmptyError(value)) continue;
				for (const line of errorText(key, value)) notice(`${key}-${at}-${line.length}`, line, "warning");
				continue;
			}
			notice(`${key}-${at}`, words(value), key === "notice" ? "default" : "warning");
		}
		if (data.outputTruncated || data.unreadable)
			notice(`cut-${at}`, "结果已截断，列表只代表本次返回的范围。", "warning");
	};

	const metricsOf = (key: string, entry: Record<string, unknown>) => {
		if (key === "counts")
			return [
				{ label: "次数", value: measure("n", entry.n) },
				{ label: "最近一次", value: measure("last", entry.last) },
			].filter((metric) => metric.value !== "未知");
		if (key === "sources")
			return [
				{ label: "序号", value: words(entry.rank) },
				{ label: "取得正文", value: measure("fetched", entry.fetched ?? false) },
			];
		const hasSizeKey = "size" in entry;
		return Object.entries(entry)
			.filter(
				([field, value]) =>
					!nameKeys.includes(field) &&
					!metricSkips.has(field) &&
					field !== "ext" &&
					(field !== "bytes" || !hasSizeKey) &&
					!(field === "pct" && value == null),
			)
			.map(([field, value]) => ({
				label: label(field),
				value: field === "size" && value == null ? "大小未知" : measure(field, value),
			}));
	};
	const nameOf = (key: string, entry: Record<string, unknown>, index: number) => {
		if (key === "counts") return `${words(entry.provider ?? "未知来源")} / ${words(entry.id ?? "-")}`;
		for (const field of nameKeys) if (entry[field] != null) return words(entry[field]);
		return `${index + 1}`;
	};

	// 画布把同组的部分字段合并或改名，这里按组逐项处理。
	const entryRows = (key: string, entry: Record<string, unknown>, hidden: Set<string>) => {
		const rows = key === "startupFolders" ? [{ label: "路径", value: words(entry.path) }] : [];
		if (key === "startupFolders")
			for (const item of Array.isArray(entry.items) ? entry.items : []) {
				const file = record(item);
				if (file) rows.push({ label: words(file.name), value: measure("disabled", file.disabled) });
			}
		if (key === "startupFolders") return rows;
		const skip = new Set<string>(hidden);
		if (key === "space" || key === "volumes") skip.add("drive");
		if (key === "regItems") skip.add("name");
		if (key === "services") skip.add("display");
		return Object.entries(entry)
			.filter(([field]) => !noticeKeys.has(field) && !skip.has(field))
			.map(([field, value]) => ({
				label: label(field),
				value: field === "label" && value == null ? "（无卷标）" : measure(field, value),
			}));
	};
	const appendGroup = (
		data: Record<string, unknown> | undefined,
		id: string,
		heading: string | undefined,
		depth = 0,
	) => {
		if (!data || depth > 2) return;
		const start = blocks.length;
		const hidden = hiddenKeys[call.name] ?? new Set<string>();
		const rows: { label: string; value: string }[] = [];
		for (const [key, value] of Object.entries(data)) {
			if (noticeKeys.has(key) || hidden.has(key)) continue;
			if (call.name === "eventlog" && scope === "detail" && key === "msg" && typeof value === "string") {
				push({ kind: "text", id: `${id}-message`, text: value });
				continue;
			}
			if (key === "stats" && record(value)) continue;
			if (Array.isArray(value)) {
				if (key === "scannedRoots" || key === "partialRoots" || key === "loadedModules") {
					if (value.length) rows.push({ label: label(key), value: value.map(words).join("、") });
					continue;
				}
				if (!value.length) {
					notice(`${id}-${key}-empty`, `${label(key)}：本次没有结果`, "default");
					continue;
				}
				if (key === "passages") {
					value.forEach((item, index) => {
						const passage = record(item);
						const source = passage?.source_url;
						push({
							kind: "text",
							id: `${id}-${key}-${index}`,
							text: source == null ? words(passage?.text) : `${words(passage?.text)}\n\n来源：${words(source)}`,
						});
					});
					continue;
				}
				if (rankings.has(key)) {
					const entries = value.map((item, index) => {
						const entry = record(item);
						return entry
							? { name: nameOf(key, entry, index), metrics: metricsOf(key, entry) }
							: { name: `${index + 1}`, metrics: [{ label: "结果", value: words(item) }] };
					});
					// 画布排行组不渲染分组标题。
					push({ kind: "listing", id: `${id}-${key}`, items: entries });
					continue;
				}
				value.forEach((item, index) => {
					const entry = record(item);
					if (!entry) {
						push({ kind: "text", id: `${id}-${key}-${index}`, text: words(item) });
						return;
					}
					const rows = entryRows(key, entry, hidden);
					appendMergedRows(key, entry, rows);
					push({ kind: "fields", id: `${id}-${key}-${index}`, title: groupHeadings[key]?.(entry, index), rows });
				});
				continue;
			}
			if (key === "filesScanned" || key === "elapsedSec") continue;
			if (key === "pagefile" && Array.isArray(value)) continue;
			if (record(value) && depth < 2) {
				appendGroup(record(value), `${id}-${key}`, label(key), depth + 1);
				continue;
			}
			if (value === null && nullableKeys.has(key)) continue;
			if (typeof value !== "object" || value === null) rows.push({ label: label(key), value: measure(key, value) });
		}
		if (rows.length) blocks.splice(start, 0, { kind: "fields", id, title: heading, rows });
		if (data.stats && record(data.stats)) {
			const stats = record(data.stats)!;
			const target = blocks[blocks.findIndex((block) => block.kind === "fields" && block.id === id)];
			const row = {
				label: "扫描统计",
				value:
					stats.elapsedSec != null
						? `${words(stats.filesScanned)} 个文件 · 用时 ${words(stats.elapsedSec)}s`
						: `${words(stats.filesScanned)} 个文件`,
			};
			if (target?.kind === "fields") target.rows.push(row);
			else blocks.splice(start, 0, { kind: "fields", id, title: heading, rows: [row] });
		}
	};
	// 画布把同组的剩余容量与已用比例合并成一行。
	const appendMergedRows = (
		_key: string,
		entry: Record<string, unknown>,
		rows: { label: string; value: string }[],
	) => {
		if (entry.freeGB == null && entry.usedPct == null) return;
		const free = rows.findIndex((row) => row.label === label("freeGB"));
		const used = rows.findIndex((row) => row.label === label("usedPct"));
		if (free < 0 && used < 0) return;
		const value = [
			free >= 0 ? measure("freeGB", entry.freeGB) : "",
			used >= 0 ? `已用 ${measure("usedPct", entry.usedPct)}` : "",
		]
			.filter(Boolean)
			.join(" · ");
		for (const index of [used, free].filter((at) => at >= 0).sort((a, b) => b - a)) rows.splice(index, 1);
		rows.push({ label: "剩余", value });
	};

	if (status === "error") {
		notice("error", words(detail?.error ?? source?.error ?? raw), "danger");
		return { status, blocks, raw };
	}
	if (call.name === "source_check") {
		const artifact = record(detail?.artifact);
		const claims = Array.isArray(artifact?.claims) ? artifact.claims : [];
		if (claims.length)
			push({
				kind: "fields",
				id: "claims",
				title: "主张判断",
				rows: claims.flatMap((item, index) => {
					const claim = record(item) ?? {};
					return [
						...(index === 0 && artifact?.query != null ? [{ label: "主张", value: words(artifact.query) }] : []),
						{ label: "状态", value: words(claim.status) },
						{ label: "可信度", value: words(claim.confidence) },
						{ label: "理由", value: words(claim.rationale) },
					];
				}),
			});
		if (Array.isArray(artifact?.sources) && artifact.sources.length)
			appendGroup({ sources: artifact.sources }, "sources", undefined);
		if (Array.isArray(artifact?.passages) && artifact.passages.length)
			appendGroup({ passages: artifact.passages }, "passages", undefined);
		if (detail)
			push({
				kind: "fields",
				id: "source-metadata",
				title: "继续查看",
				rows: (["responseId", "sourceCount", "passageCount"] as const)
					.filter((key) => detail[key] != null)
					.map((key) => ({ label: label(key), value: measure(key, detail[key]) })),
			});
		pushNotices(detail);
	} else if (textTools.has(call.name)) {
		if (detail) appendGroup(detail, "result", undefined);
		const readPath = call.name === "read" ? (detail?.path ?? call.arguments.path) : undefined;
		if (readPath)
			blocks.unshift({
				kind: "fields",
				id: "read-path",
				rows: [{ label: "绝对路径", value: words(readPath) }],
			});
		const readKind = call.name === "read" && typeof detail?.kind === "string" ? detail.kind : undefined;
		if (readKind === "text") {
			if (typeof detail?.content === "string" && detail.content)
				push({ kind: "text", id: "content", text: detail.content });
		} else if (call.name === "get_search_content" && typeof detail?.content === "string") {
			if (detail.content) push({ kind: "text", id: "content", text: detail.content });
		} else if (call.name === "pwsh" && typeof detail?.output === "string") {
			if (detail.output) push({ kind: "text", id: "content", text: detail.output });
		} else if (
			raw &&
			!(call.name === "read" && (readKind === "image" || (images.length && /^Read image file \[/.test(raw))))
		)
			push({ kind: "text", id: "content", text: raw });
		if (call.name === "get_search_content" && detail?.truncated)
			notice(
				"continue",
				typeof detail.nextOffset === "number"
					? `JSON 字符片段，非完整结论 · 已截断，续读 offset=${detail.nextOffset}`
					: "JSON 字符片段，非完整结论 · 已截断，仅展示部分命中",
				"warning",
			);
		pushNotices(detail);
	} else if (diagnostics.has(call.name)) {
		if (call.name === "startup" && record(detail?.startup)) {
			const startup = record(detail?.startup)!;
			const summary: [string, string][] = [
				["注册表自启项", "regItems"],
				["启动文件夹", "startupFolders"],
				["自启服务", "services"],
			];
			push({
				kind: "fields",
				id: "startup-summary",
				title: "自启概况",
				rows: summary.map(([text, key]) => ({
					label: text,
					value: Array.isArray(startup[key]) ? String(startup[key].length) : "未知",
				})),
			});
			appendGroup(startup, "startup", undefined);
		} else appendGroup(source, scope ?? call.name, call.name === "ls" ? "目录概况" : undefined);
		if (source !== detail && detail)
			appendGroup(
				Object.fromEntries(Object.entries(detail).filter(([key]) => key.includes("Notice") || key === "degraded")),
				"collection",
				undefined,
			);
		pushNotices(source);
		if (source !== detail) pushNotices(detail);
	} else {
		const fallbackObj = source ?? detail;
		if (fallbackObj) appendGroup(fallbackObj, "result", undefined);
		if (raw) push({ kind: "text", id: "content", text: raw });
		pushNotices(detail);
	}
	const imageBlocks: Block[] = images.map((image, index) => ({
		kind: "image",
		id: `image-${index}`,
		mimeType: image.mimeType,
		data: image.data,
	}));
	if (call.name === "read") blocks.unshift(...imageBlocks);
	else blocks.push(...imageBlocks);
	if (!blocks.length) push({ kind: "text", id: "fallback", text: call.name === "pwsh" || !raw ? "结果为空" : raw });
	return { status, blocks, raw };
}
