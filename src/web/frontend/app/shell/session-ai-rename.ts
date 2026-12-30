import { apiJson, sessionPath } from "../data/api.ts";
import { sanitizeErrorDetail } from "../data/error-presenter.ts";

export const MAX_AI_RENAME_CONCURRENCY = 3;

type TitleGenerationFailureItem = {
	sessionId?: string;
	title: string;
	reason: string;
};

type TitleFailureKind = "automatic" | "manual_single" | "manual_batch";

export type TitleFailureNoticeState = {
	kind: TitleFailureKind;
	succeededCount: number;
	items: readonly TitleGenerationFailureItem[];
};

/** 清洗命名失败文案：先脱敏硬凭据与票据参数，再将中文感叹号替换为句号，空串回退至兜底句。 */
export function sanitizeTitleFailureReason(raw: string | null | undefined, fallback: string): string {
	const cleaned = sanitizeErrorDetail((raw ?? "").trim())
		.replaceAll("！", "。")
		.trim();
	return cleaned || fallback;
}

/** 生成与桌面端及 DESIGN.md 对齐的顶部气泡失败提示文案（无中文感叹号）。 */
export function formatTitleFailureNotice(state: TitleFailureNoticeState): string {
	const items = state.items;
	if (!items.length) return "";
	const succeeded = Math.max(0, state.succeededCount);
	const failed = items.length;
	const first = items[0]!;
	const title = first.title.trim() || "新对话";
	const fallback =
		state.kind === "automatic" ? "自动生成会话标题失败，请稍后重试。" : "生成会话标题失败，请稍后重试。";
	const reason = sanitizeTitleFailureReason(first.reason, fallback);

	if (state.kind === "automatic") {
		return failed === 1 ? `自动命名失败（${title}）：${reason}` : `${failed} 个会话自动命名失败：${reason}`;
	}
	if (failed === 1 && succeeded === 0) {
		return `AI 重命名失败（${title}）：${reason}`;
	}
	if (succeeded > 0 && failed === 1) {
		return `已完成 ${succeeded} 个会话，1 个失败（${title}）：${reason}`;
	}
	if (succeeded > 0 && failed > 1) {
		return `已完成 ${succeeded} 个会话，${failed} 个 AI 重命名失败：${reason}`;
	}
	return `${failed} 个会话 AI 重命名失败：${reason}`;
}

export type AiRenameTarget = {
	id: string;
	title: string;
};

export type ResetTitleResponse = {
	id: string;
	name: string | null;
	retried: boolean;
	truncated: boolean;
};

export type AiRenameSuccess = {
	id: string;
	title: string;
	name: string | null;
	retried: boolean;
	truncated: boolean;
};

type AiRenameFailure = {
	id: string;
	title: string;
	reason: string;
};

export type AiRenameBatchResult = {
	succeeded: AiRenameSuccess[];
	failed: AiRenameFailure[];
};

export async function resetSessionTitle(
	id: string,
	options: { signal?: AbortSignal } = {},
): Promise<ResetTitleResponse> {
	return apiJson<ResetTitleResponse>(sessionPath(id, "/reset-title"), {
		method: "POST",
		body: {},
		signal: options.signal,
	});
}

/**
 * 跨批次共享并发闸门：即使多次触发批量 AI 重命名，壳级全局在途请求数仍严格 <= maxConcurrency。
 */
export type AiRenameScheduler = {
	run: <T>(signal: AbortSignal | undefined, task: () => Promise<T>) => Promise<T>;
};

export function createAiRenameScheduler(maxConcurrency = MAX_AI_RENAME_CONCURRENCY): AiRenameScheduler {
	const limit = Math.max(1, Math.min(MAX_AI_RENAME_CONCURRENCY, maxConcurrency));
	let active = 0;
	const queue: Array<() => void> = [];

	function acquire(signal: AbortSignal | undefined): Promise<void> {
		if (signal?.aborted) {
			return Promise.reject(new DOMException("Aborted", "AbortError"));
		}
		if (active < limit) {
			active++;
			return Promise.resolve();
		}
		return new Promise<void>((resolve, reject) => {
			let settled = false;
			const onAbort = () => {
				if (settled) return;
				settled = true;
				const idx = queue.indexOf(grant);
				if (idx >= 0) queue.splice(idx, 1);
				reject(new DOMException("Aborted", "AbortError"));
			};
			const grant = () => {
				if (settled) return;
				settled = true;
				signal?.removeEventListener("abort", onAbort);
				if (signal?.aborted) {
					reject(new DOMException("Aborted", "AbortError"));
					release();
					return;
				}
				active++;
				resolve();
			};
			signal?.addEventListener("abort", onAbort, { once: true });
			queue.push(grant);
		});
	}

	function release(): void {
		active = Math.max(0, active - 1);
		const next = queue.shift();
		if (next) next();
	}

	return {
		async run<T>(signal: AbortSignal | undefined, task: () => Promise<T>): Promise<T> {
			await acquire(signal);
			try {
				if (signal?.aborted) {
					throw new DOMException("Aborted", "AbortError");
				}
				return await task();
			} finally {
				release();
			}
		},
	};
}

function isAbortError(cause: unknown): boolean {
	return cause instanceof Error && cause.name === "AbortError";
}

/**
 * 管理态批量右键菜单目标解析：
 * 若右键行位于当前已选集合中，作用于全部已选中会话；否则仅作用于右键行对应会话。
 */
export function resolveBatchMenuTargets<T extends { id: string }>(
	sessions: readonly T[],
	selection: ReadonlySet<string> | null | undefined,
	clicked: T,
): T[] {
	if (selection?.has(clicked.id)) {
		const selected = sessions.filter((session) => selection.has(session.id));
		if (selected.length > 0) return selected;
	}
	const matched = sessions.find((session) => session.id === clicked.id);
	return [matched ?? clicked];
}

/**
 * 批量执行 AI 重命名：严格限并发 3，支持跨批次共享闸门与通道切换取消信号；
 * 单条成功后即时回调刷新列表，全部结束后按原顺序汇总成功项与失败项。
 */
export async function aiRenameSessions(
	targets: readonly AiRenameTarget[],
	options: {
		concurrency?: number;
		signal?: AbortSignal;
		scheduler?: AiRenameScheduler;
		rename?: (id: string, signal?: AbortSignal) => Promise<ResetTitleResponse>;
		onItemSuccess?: (item: AiRenameSuccess) => void | Promise<void>;
		onItemSettled?: (id: string) => void;
	} = {},
): Promise<AiRenameBatchResult> {
	const unique: AiRenameTarget[] = [];
	const seen = new Set<string>();
	for (const target of targets) {
		if (!target.id || seen.has(target.id)) continue;
		seen.add(target.id);
		unique.push(target);
	}
	if (!unique.length || options.signal?.aborted) return { succeeded: [], failed: [] };

	const requested = options.concurrency ?? MAX_AI_RENAME_CONCURRENCY;
	const limit = Math.max(1, Math.min(MAX_AI_RENAME_CONCURRENCY, requested, unique.length));
	const rename = options.rename ?? ((id: string, signal?: AbortSignal) => resetSessionTitle(id, { signal }));
	const signal = options.signal;
	const scheduler = options.scheduler;

	type SlotOutcome = { ok: true; item: AiRenameSuccess } | { ok: false; item: AiRenameFailure } | { aborted: true };
	const slots = new Array<SlotOutcome>(unique.length);
	let cursor = 0;

	async function worker(): Promise<void> {
		while (true) {
			if (signal?.aborted) return;
			const index = cursor++;
			if (index >= unique.length) return;
			const target = unique[index]!;
			try {
				const invoke = () => rename(target.id, signal);
				const response = scheduler ? await scheduler.run(signal, invoke) : await invoke();
				if (signal?.aborted) {
					slots[index] = { aborted: true };
					return;
				}
				const item: AiRenameSuccess = {
					id: response.id || target.id,
					title: target.title,
					name: response.name ?? null,
					retried: Boolean(response.retried),
					truncated: Boolean(response.truncated),
				};
				slots[index] = { ok: true, item };
				try {
					await options.onItemSuccess?.(item);
				} catch {
					/* 单次列表刷新异常不影响其余批量任务。 */
				}
			} catch (cause) {
				if (signal?.aborted || isAbortError(cause)) {
					slots[index] = { aborted: true };
					return;
				}
				const rawReason =
					cause instanceof Error && cause.message.trim() ? cause.message.trim() : "生成会话标题失败，请稍后重试。";
				const reason = sanitizeTitleFailureReason(rawReason, "生成会话标题失败，请稍后重试。");
				slots[index] = {
					ok: false,
					item: {
						id: target.id,
						title: (target.title ?? "").trim() || "新对话",
						reason,
					},
				};
			} finally {
				options.onItemSettled?.(target.id);
			}
		}
	}

	await Promise.all(Array.from({ length: limit }, () => worker()));

	const succeeded: AiRenameSuccess[] = [];
	const failed: AiRenameFailure[] = [];
	for (const slot of slots) {
		if (!slot || "aborted" in slot) continue;
		if (slot.ok) succeeded.push(slot.item);
		else failed.push(slot.item);
	}
	return { succeeded, failed };
}
