import type { Message, RunbookExecution } from "../data/types.ts";
import { type SpecialToolCall, specialToolKind } from "./tool-kind.ts";
import { type ToolState, toolState } from "./tool-state.ts";

export { type SpecialToolCall, specialToolKind } from "./tool-kind.ts";
export type SpecialStatus = ToolState | "cancelled" | "unknown";
type SpecialField = { label: string; value: string };
type RunbookStepPolicy = {
	executable: boolean;
	requiresConfirm: boolean;
	blockedReason?: string;
};
export function runbookExecutionMatchesCard(
	execution: Pick<RunbookExecution, "entryId" | "toolCallId" | "runbookId" | "version">,
	card: { entryId?: string; toolCallId: string; runbookId?: string; version: number | null },
): boolean {
	return (
		execution.runbookId === card.runbookId &&
		execution.version === card.version &&
		(execution.entryId == null || execution.entryId === card.entryId) &&
		(execution.toolCallId == null || execution.toolCallId === card.toolCallId)
	);
}

export function runbookShellLabel(shell: string, legacy?: boolean): string {
	const lower = shell.trim().toLowerCase();
	if (lower === "powershell" || lower === "pwsh") return legacy ? "Windows PowerShell 5.1" : "内置 Pwsh 7";
	return lower === "cmd" ? "cmd" : "环境未知";
}

export function canStartRunbookStep(view: Extract<SpecialToolView, { kind: "runbook" }>, index: number): boolean {
	const policy = view.stepPolicies[index];
	return (
		view.status === "success" &&
		!view.deprecated &&
		!view.execDisabled &&
		!view.legacyEngine &&
		view.execAvailable &&
		view.machineMatched &&
		policy?.executable === true &&
		!policy.blockedReason
	);
}

export class RunbookConfirmStack {
	private entries: { card: symbol; step: number }[] = [];

	open(card: symbol, step: number) {
		this.close(card, step);
		this.entries.push({ card, step });
	}

	close(card: symbol, step?: number) {
		this.entries = this.entries.filter((entry) => entry.card !== card || (step !== undefined && entry.step !== step));
	}

	topStep(card: symbol): number | undefined {
		const top = this.entries.at(-1);
		return top?.card === card ? top.step : undefined;
	}
}

export type CodemodeNestedCallView = {
	id: string;
	name: string;
	argsPreview: string;
	status: "running" | "ok" | "error" | "cancelled";
	durationMs: number | null;
	detail: string;
	imageIndices: number[];
};
export type CodemodeImageView = {
	mimeType: string;
	data: string;
};
export function unclaimedCodemodeImages(images: CodemodeImageView[], calls: CodemodeNestedCallView[]) {
	const claimed = new Set(calls.flatMap((call) => call.imageIndices));
	return images.flatMap((img, idx) => (claimed.has(idx) ? [] : [{ idx, img }]));
}

type SpecialVolume = {
	id: string;
	drive: string;
	conversion: string;
	conversionCode: number | null;
	lock: string;
	percentage: number | null;
	operation: string;
	reason: string;
	errors: string[];
};
type Base = {
	status: SpecialStatus;
	title: string;
	summary: string;
	raw: string;
	fields: SpecialField[];
	errors: string[];
};
export type SpecialToolView =
	| (Base & {
			kind: "sys-overview";
			machine: string;
			cpu: number | null;
			cores: number | null;
			memory: number | null;
			capacity: string;
			uptime: string;
	  })
	| (Base & {
			kind: "runbook";
			runbookId?: string;
			commands: { shell: string; admin: boolean; summary: string; command: string }[];
			stepPolicies: RunbookStepPolicy[];
			level: string;
			count: number | null;
			version: number | null;
			planned: boolean;
			machineMatched: boolean;
			execAvailable: boolean;
			execDisabled?: boolean;
			elevated?: boolean;
			legacyEngine?: boolean;
			deprecated?: boolean;
			deprecatedReason?: string;
			delivery?: {
				name: string;
				file: string;
				level: string;
				count: number | null;
			};
	  })
	| (Base & { kind: "web-search"; queries: string[]; successful: number | null; unstructured: boolean })
	| (Base & { kind: "bitlocker"; scope: "unlock" | "decrypt"; volumes: SpecialVolume[] })
	| (Base & {
			kind: "codemode";
			code: string;
			lineCount: number;
			calls: CodemodeNestedCallView[];
			outputTruncated: boolean;
			imageCount: number;
			images: CodemodeImageView[];
			consoleLines: string[];
			storeKeysWritten: string[];
			errorKind: string;
			errorSummary: string;
			elapsedMs: number | null;
			streamingCode: boolean;
	  });

const record = (v: unknown): Record<string, unknown> | undefined =>
	v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : undefined;
const string = (v: unknown, fallback = "") => (typeof v === "string" ? v : fallback);
const number = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : null);
const list = (v: unknown) => (Array.isArray(v) ? v : []);
const objects = (v: unknown) =>
	list(v)
		.map(record)
		.filter((x): x is Record<string, unknown> => !!x);
const gb = (v: unknown) => (number(v) === null ? "未知" : `${(Number(v) / 1024).toFixed(1).replace(/\.0$/, "")}`);
const rawOf = (result?: Message) =>
	!result
		? ""
		: typeof result.content === "string"
			? result.content
			: result.content
					.filter((p) => p.type === "text")
					.map((p) => p.text)
					.join("\n");
const errorText = (v: unknown): string => {
	const e = record(v);
	if (!e) return v == null || v === "" ? "" : String(v);
	if (Object.keys(e).length === 0) return "";
	const code = number(e.code);
	const text = [
		string(e.source),
		code === null ? "" : `0x${code.toString(16).toUpperCase().padStart(8, "0")}`,
		string(e.message),
	]
		.filter(Boolean)
		.join(" · ");
	return text || JSON.stringify(e);
};
const errorsOf = (...values: unknown[]): string[] =>
	values.flatMap((v) => (Array.isArray(v) ? v.map(errorText) : [errorText(v)])).filter(Boolean);
const field = (label: string, value: unknown): SpecialField => ({
	label,
	value: value == null ? "未知" : String(value),
});
export const conversionLabel = (v: number | null) =>
	v === null
		? "状态未确认"
		: ((
				{ 0: "完全解密", 1: "已加密", 2: "加密中", 3: "解密中", 4: "加密暂停", 5: "解密暂停" } as Record<
					number,
					string
				>
			)[v] ?? `未知状态 (${v})`);
export const lockLabel = (v: number | null) => (v === 0 ? "已解锁" : v === 1 ? "已锁定" : "锁定状态未确认");

/** 扫描当前会话分支条目与快照标记，汇总所有已废弃的 runbookId → 原因。 */
export function collectDeprecatedRunbooks(
	entries: readonly { message?: Message }[],
	snapshotMap?: Record<string, string | null>,
): Record<string, string | undefined> {
	const deprecated = new Map<string, string | undefined>();
	for (const [id, reason] of Object.entries(snapshotMap ?? {})) {
		deprecated.set(id, reason?.trim() || undefined);
	}
	const pending = new Set<string>();
	for (const { message } of entries) {
		if (message?.role === "assistant" || message?.role === "user") pending.clear();
		if (message?.role === "assistant" && Array.isArray(message.content)) {
			for (const part of message.content) {
				if (part.type === "toolCall" && part.name === "runbook" && part.arguments.action === "deprecate") {
					pending.add(part.id);
				}
			}
		}
		if (message?.role !== "toolResult" || message.toolName !== "runbook" || !message.toolCallId) continue;
		if (!pending.delete(message.toolCallId) || message.isError) continue;
		const rb = record(record(message.details)?.runbook);
		if (rb?.action !== "deprecated") continue;
		const id = string(rb.runbookId).trim();
		if (id) deprecated.set(id, string(rb.reason).trim() || undefined);
	}
	return Object.fromEntries(deprecated);
}

export function mapSpecialTool(call: SpecialToolCall, result?: Message, live = false): SpecialToolView | undefined {
	const kind = specialToolKind(call);
	if (!kind) return undefined;
	const details = record(result?.details);
	const raw = rawOf(result);
	const initial = toolState(result, "success", live, call.execution?.startedAt !== undefined);
	const commonErrors = errorsOf(details?.error, result?.isError && details?.error == null ? raw : undefined);
	const base: Base = {
		status: initial,
		title: "",
		summary:
			initial === "pending"
				? "等待执行"
				: initial === "running"
					? "执行中"
					: initial === "interrupted"
						? "未完成或已中断"
						: "已完成",
		raw,
		fields: [],
		errors: commonErrors,
	};
	if (kind === "sys-overview") {
		const source = record(details?.overview);
		const mem = record(source?.mem),
			machine = record(source?.machine),
			uptime = record(source?.uptime);
		const errors = [...commonErrors, ...errorsOf(source?.error, source?.collectionErrors, source?.counterErrors)];
		const status = !result
			? initial
			: result.isError || source?.error != null
				? "error"
				: !source ||
						source.degraded ||
						errors.length ||
						number(source.cpuTotalPct) === null ||
						number(mem?.usedPct) === null
					? "degraded"
					: "success";
		const fields = [
			field("机型", [string(machine?.vendor), string(machine?.model)].filter(Boolean).join(" · ") || "未知"),
			field("处理器", machine?.cpu),
			field("逻辑核心", source?.logicalCores),
			field(
				"内核池",
				record(source?.pool)?.nonpagedMB == null
					? "未知"
					: `${record(source?.pool)?.nonpagedMB} MB 非分页 / ${record(source?.pool)?.pagedMB ?? "未知"} MB 分页`,
			),
			...objects(source?.pagefile).map((p) =>
				field(string(p.name, "页面文件"), `${gb(p.usedMB)} / ${gb(p.allocMB)} GB`),
			),
			field("开机时间", uptime?.bootTime),
		];
		return {
			...base,
			kind,
			status,
			title: "整机概览",
			summary: !result
				? base.summary === "执行中" || base.summary === "等待执行"
					? "正在采集"
					: base.summary === "未完成或已中断"
						? "已中断"
						: base.summary
				: status === "error"
					? "采集失败"
					: status === "degraded"
						? "部分数据缺失"
						: "已采集",
			machine: [
				string(machine?.vendor),
				string(machine?.cpu),
				mem?.totalMB == null ? "" : `${gb(mem.totalMB)} GB 内存`,
			]
				.filter(Boolean)
				.join(" · "),
			cpu: number(source?.cpuTotalPct),
			cores: number(source?.logicalCores),
			memory: number(mem?.usedPct),
			capacity: !mem ? "容量未知" : `${gb(mem.usedMB)} / ${gb(mem.totalMB)} GB`,
			uptime: string(uptime?.text),
			fields: status === "error" ? [] : fields,
			errors,
		};
	}
	if (kind === "runbook") {
		let source = record(details?.runbook);
		if (!source && result && !result.isError) {
			try {
				source = record(record(JSON.parse(raw))?.runbook);
			} catch {
				/* 原文不完整时使用调用预览。 */
			}
		}
		const errors = [...commonErrors, ...errorsOf(source?.error)];
		const status = !result ? initial : result.isError || errors.length ? "error" : !source ? "degraded" : "success";
		const stripVerbatimPrefix = (p: string) =>
			p.startsWith("\\\\?\\UNC\\") ? `\\\\${p.slice(8)}` : p.startsWith("\\\\?\\") ? p.slice(4) : p;
		const delivery =
			result && status === "success" && typeof source?.file === "string"
				? {
						file: stripVerbatimPrefix(source.file),
						name: string(source.name, "命令清单.txt"),
						level: string(source.levelLabel, "风险档未知"),
						count: number(source.items),
					}
				: undefined;
		const resultCommands = objects(source?.commands);
		const callCommands = objects(call.arguments.items);
		const commands = (Array.isArray(source?.commands) ? resultCommands : callCommands).map((i) => ({
			shell: string(i.shell, "环境未知"),
			admin: i.admin === true,
			summary: string(i.summary),
			command: string(i.command),
		}));
		const rawPolicies = objects(source?.stepPolicies);
		const levelRaw = string(source?.level);
		const levelLabel = string(source?.levelLabel, "风险档未知");
		const stepPolicies: RunbookStepPolicy[] = commands.map((cmd, idx) => {
			const policy = rawPolicies[idx];
			if (policy) {
				return {
					executable: policy.executable === true,
					requiresConfirm: policy.requiresConfirm === true,
					blockedReason: string(policy.blockedReason) || undefined,
				};
			}
			const shellLower = cmd.shell.trim().toLowerCase();
			const isPs = shellLower === "powershell" || shellLower === "pwsh";
			return {
				executable: isPs,
				requiresConfirm: levelRaw === "confirm" || levelLabel === "需确认",
				blockedReason: undefined,
			};
		});
		return {
			...base,
			kind,
			status,
			runbookId: string(source?.runbookId) || undefined,
			title: string(source?.title, string(call.arguments.title, "命令清单")),
			count: number(source?.items) ?? (commands.length || null),
			level: levelLabel,
			version: number(source?.version),
			planned: source?.action === "planned",
			machineMatched: source?.machineMatched === true,
			execAvailable: source?.execAvailable === true,
			execDisabled: source?.execDisabled === true || undefined,
			elevated: typeof source?.elevated === "boolean" ? source.elevated : undefined,
			legacyEngine: source?.legacyEngine === true || undefined,
			deprecated: source?.deprecated === true || undefined,
			deprecatedReason: string(source?.deprecatedReason).trim() || string(source?.reason).trim() || undefined,
			summary: !result
				? base.summary
				: status === "error"
					? "生成失败"
					: source?.action === "planned"
						? "方案已保存"
						: delivery
							? "已生成"
							: "交付结果缺失",
			commands,
			stepPolicies,
			delivery,
			fields: delivery ? [field("文件路径", delivery.file)] : [],
			errors,
		};
	}
	if (kind === "web-search") {
		const values = call.arguments.queries ?? call.arguments.query;
		const queries = (Array.isArray(values) ? values : [values]).filter((q): q is string => typeof q === "string");
		const successful = number(details?.successfulQueries),
			count = number(details?.queryCount) ?? queries.length;
		const partial = successful !== null && successful < count,
			failed = successful === 0 && count > 0;
		const errors = [
			...commonErrors,
			...errorsOf(details?.collectionErrors),
			...objects(details?.queries).flatMap((q) => errorsOf(q.error)),
		];
		const status = !result
			? initial
			: result.isError || details?.error != null || failed
				? "error"
				: partial || details?.degraded || errors.length > 0 || !details
					? "degraded"
					: "success";
		return {
			...base,
			kind,
			status,
			title: "联网检索",
			summary: !result
				? initial === "running"
					? "正在联网检索…"
					: initial === "pending"
						? "等待联网检索"
						: "联网检索未完成"
				: status === "error"
					? "联网检索失败"
					: status === "degraded"
						? details
							? "部分检索完成"
							: "检索状态未确认"
						: "已联网检索",
			queries,
			successful,
			unstructured: !details,
			errors: errors.length
				? errors
				: failed
					? ["全部查询失败"]
					: partial
						? [`${count - (successful ?? 0)} 项查询未完成`]
						: [],
		};
	}
	if (kind === "codemode") {
		const code = string(call.arguments.code);
		const partial = record(call.execution?.partialDetails);
		const active = details ?? partial;
		const firstCommentTitle = (() => {
			for (const rawLine of code.split(/\r?\n/)) {
				const trimmed = rawLine.trim();
				if (!trimmed) continue;
				if (!trimmed.startsWith("//")) return "";
				const comment = trimmed.slice(2).trim();
				if (comment.startsWith("@options")) continue;
				return comment;
			}
			return "";
		})();
		const title = string(active?.title) || firstCommentTitle || "脚本沙箱";
		const computedLines = code ? code.split(/\r?\n/).length : 0;
		const lineCount = number(active?.lineCount) ?? computedLines;
		const calls: CodemodeNestedCallView[] = objects(active?.calls).map((item, idx) => {
			const rawStatus = string(item.status, "ok");
			const status: CodemodeNestedCallView["status"] =
				rawStatus === "running" || rawStatus === "error" || rawStatus === "cancelled" ? rawStatus : "ok";
			const imageIndices = list(item.imageIndices).filter(
				(n): n is number => typeof n === "number" && Number.isInteger(n) && n >= 0,
			);
			return {
				id: string(item.id, `call-${idx + 1}`),
				name: string(item.name, "tool"),
				argsPreview: string(item.argsPreview),
				status,
				durationMs: number(item.durationMs),
				detail: string(item.detail),
				imageIndices,
			};
		});
		const outputTruncated = active?.outputTruncated === true;
		const images: CodemodeImageView[] =
			result && Array.isArray(result.content)
				? result.content.flatMap((part) =>
						part.type === "image" &&
						["image/png", "image/jpeg", "image/gif", "image/webp"].includes(part.mimeType) &&
						part.data.trim()
							? [{ mimeType: part.mimeType, data: part.data }]
							: [],
					)
				: [];
		const imageCount = number(active?.imageCount) ?? images.length;
		const consoleLines = list(active?.consoleLines).filter((line): line is string => typeof line === "string");
		const storeKeysWritten = list(active?.storeKeysWritten).filter((k): k is string => typeof k === "string");
		const errorKind = string(active?.errorKind);
		const errorSummary = string(active?.errorSummary);
		const elapsedMs = number(active?.elapsedMs);
		const hasStarted = call.execution?.startedAt !== undefined || partial !== undefined;
		let status: SpecialStatus;
		let summary: string;
		let streamingCode = false;
		if (!result) {
			if (!live) {
				status = "interrupted";
				summary = "已中止";
			} else if (hasStarted) {
				status = "running";
				summary = "运行中";
			} else {
				status = "pending";
				summary = "生成中";
				streamingCode = true;
			}
		} else if (errorKind === "aborted") {
			status = "interrupted";
			summary = "已中止";
		} else if (errorKind === "timeout") {
			status = "error";
			summary = "执行超时";
		} else if (result.isError || Boolean(errorKind)) {
			status = "error";
			summary = "执行失败";
		} else if (calls.some((c) => c.status === "error" || c.status === "cancelled") || outputTruncated) {
			status = "degraded";
			summary = calls.some((c) => c.status === "error" || c.status === "cancelled") ? "部分失败" : "输出已截断";
		} else {
			status = "success";
			summary = "已完成";
		}
		const errors = [...commonErrors, ...(errorSummary ? [errorSummary] : [])].filter(
			(msg, idx, arr) => msg && arr.indexOf(msg) === idx,
		);
		return {
			...base,
			kind,
			status,
			title,
			summary,
			code,
			lineCount,
			calls,
			outputTruncated,
			imageCount,
			images,
			consoleLines,
			storeKeysWritten,
			errorKind,
			errorSummary,
			elapsedMs,
			streamingCode,
			errors,
		};
	}
	const source = record(details?.bitlocker),
		topOperation = record(source?.operation),
		scope = call.arguments.scope === "unlock" ? "unlock" : "decrypt";
	const driveValue = string(call.arguments.drive);
	const drive = /^[a-z]:?$/i.test(driveValue) ? `${driveValue[0]!.toUpperCase()}:` : "目标待确定";
	const volumes = objects(source?.volumes).map((v): SpecialVolume => {
		const op = record(v.operation);
		return {
			id: string(v.volumeId),
			drive: string(v.drive, "无盘符"),
			conversion: conversionLabel(number(v.conversionStatus)),
			conversionCode: number(v.conversionStatus),
			lock: lockLabel(number(v.lockStatus)),
			percentage: number(v.encryptionPercentage),
			operation: string(op?.status),
			reason: string(op?.reason),
			errors: errorsOf(
				op?.error,
				v.collectionErrors,
				op?.returnCode ? { source: "方法返回码", code: op.returnCode } : undefined,
			),
		};
	});
	const topReason = string(topOperation?.reason);
	const errors = [
		...commonErrors,
		...errorsOf(source?.collectionErrors, !volumes.length && topReason ? topReason : undefined),
		...volumes.flatMap((v) => v.errors),
	];
	const attempted = volumes.filter((v) => v.operation !== "skipped");
	let status: SpecialStatus = initial,
		summary =
			initial === "running"
				? ((
						{
							"正在查询 BitLocker 状态": "检查卷",
							等待确认解密目标: "等待确认",
							等待本地解锁输入或确认: "等待输入",
							正在解锁并复查状态: "解锁中",
							正在提交解密并复查状态: "提交解密中",
						} as Record<string, string>
					)[call.execution?.stage ?? ""] ?? base.summary)
				: base.summary;
	if (result) {
		if (result.isError) {
			status = "error";
			summary = "执行失败";
		} else if (string(topOperation?.status) === "unknown" || volumes.some((v) => v.operation === "unknown")) {
			status = "unknown";
			summary = "结果未确认";
		} else if (attempted.some((v) => v.operation === "cancelled")) {
			const allCancelled = attempted.every((v) => v.operation === "cancelled");
			const missing = !!source?.degraded || errors.length > 0;
			status = allCancelled && !missing ? "cancelled" : "degraded";
			summary = allCancelled ? (missing ? "已取消，部分状态缺失" : "已取消") : "部分处理已取消";
		} else if (attempted.length && attempted.every((v) => v.operation === "rejected")) {
			status = "error";
			summary = scope === "unlock" ? "解锁失败" : "请求被拒绝";
		} else if (
			!source ||
			source.degraded ||
			errors.length ||
			volumes.some(
				(v) =>
					v.operation === "rejected" ||
					v.lock === "锁定状态未确认" ||
					!["accepted", "skipped", "cancelled", "unknown", "rejected"].includes(v.operation),
			)
		) {
			status = "degraded";
			summary = !source
				? "结果缺少状态信息"
				: volumes.some((v) => v.operation === "rejected")
					? "部分请求失败"
					: volumes.some((v) => !["accepted", "skipped"].includes(v.operation))
						? "请求结果缺失"
						: scope === "unlock" && volumes.length > 0 && volumes.every((v) => v.lock === "已解锁")
							? "已解锁，部分状态缺失"
							: scope === "decrypt" && volumes.length > 0 && volumes.every((v) => v.conversionCode === 0)
								? "已完全解密，部分状态缺失"
								: scope === "unlock" && volumes.some((v) => v.lock === "锁定状态未确认")
									? "锁定状态未确认"
									: "部分状态缺失";
		} else if (!volumes.length) {
			status = "unknown";
			summary = "结果未确认";
		} else {
			status = "success";
			summary =
				scope === "unlock"
					? volumes.every((v) => v.lock === "已解锁")
						? "已解锁"
						: "请求已返回"
					: volumes.every((v) => v.conversionCode === 0)
						? "已完全解密"
						: volumes.some((v) => v.conversionCode === 3)
							? "解密中"
							: "请求已返回";
		}
	}
	const fields = volumes.length
		? volumes.flatMap((v) => [
				field("目标卷", `${v.drive} · ${v.id}`),
				field("转换状态", `${v.conversion}${v.conversionCode === null ? "" : ` (${v.conversionCode})`}`),
				field("锁定状态", v.lock),
				field("请求结果", v.operation || "未知"),
				field("说明", v.reason),
				field("采集时刻", source?.collectedAt),
			])
		: topOperation
			? [field("请求结果", string(topOperation.status, "未知")), field("说明", topReason)]
			: [];
	return {
		...base,
		kind,
		status,
		title: scope === "unlock" ? `解锁 ${volumes[0]?.drive ?? drive}` : "关闭 BitLocker",
		summary,
		scope,
		volumes,
		fields,
		errors,
	};
}
