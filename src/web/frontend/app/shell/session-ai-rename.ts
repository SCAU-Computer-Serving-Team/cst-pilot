import { apiJson, sessionPath } from "../data/api.ts";

export const MAX_AI_RENAME_CONCURRENCY = 3;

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

export async function resetSessionTitle(id: string): Promise<ResetTitleResponse> {
	return apiJson<ResetTitleResponse>(sessionPath(id, "/reset-title"), {
		method: "POST",
		body: {},
	});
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
 * 批量执行 AI 重命名：严格限并发 3，单条成功后即时回调刷新列表，
 * 全部结束后按原顺序汇总成功项与失败项。
 */
export async function aiRenameSessions(
	targets: readonly AiRenameTarget[],
	options: {
		concurrency?: number;
		rename?: (id: string) => Promise<ResetTitleResponse>;
		onItemSuccess?: (item: AiRenameSuccess) => void | Promise<void>;
	} = {},
): Promise<AiRenameBatchResult> {
	const unique: AiRenameTarget[] = [];
	const seen = new Set<string>();
	for (const target of targets) {
		if (!target.id || seen.has(target.id)) continue;
		seen.add(target.id);
		unique.push(target);
	}
	if (!unique.length) return { succeeded: [], failed: [] };

	const requested = options.concurrency ?? MAX_AI_RENAME_CONCURRENCY;
	const limit = Math.max(1, Math.min(MAX_AI_RENAME_CONCURRENCY, requested, unique.length));
	const rename = options.rename ?? resetSessionTitle;

	type SlotOutcome = { ok: true; item: AiRenameSuccess } | { ok: false; item: AiRenameFailure };
	const slots = new Array<SlotOutcome>(unique.length);
	let cursor = 0;

	async function worker(): Promise<void> {
		while (true) {
			const index = cursor++;
			if (index >= unique.length) return;
			const target = unique[index]!;
			try {
				const response = await rename(target.id);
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
				const reason =
					cause instanceof Error && cause.message.trim() ? cause.message.trim() : "生成会话标题失败，请稍后重试。";
				slots[index] = {
					ok: false,
					item: {
						id: target.id,
						title: (target.title ?? "").trim() || "新对话",
						reason,
					},
				};
			}
		}
	}

	await Promise.all(Array.from({ length: limit }, () => worker()));

	const succeeded: AiRenameSuccess[] = [];
	const failed: AiRenameFailure[] = [];
	for (const slot of slots) {
		if (slot.ok) succeeded.push(slot.item);
		else failed.push(slot.item);
	}
	return { succeeded, failed };
}
