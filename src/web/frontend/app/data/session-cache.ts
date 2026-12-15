import type { InboxSnapshot, SessionDetail, SessionRow } from "./web-state";

/** 按更新时间选取最新十项；不限制日期跨度，不改变列表顺序。 */
export function recentSessionIds(rows: readonly SessionRow[]): string[] {
	const timestamp = (row: SessionRow) => {
		const time = Date.parse(row.updatedAt ?? "");
		return Number.isFinite(time) ? time : -Infinity;
	};
	return [...new Set([...rows].sort((a, b) => timestamp(b) - timestamp(a)).map((row) => row.id))].slice(0, 10);
}

export class StaleSessionDetailError extends Error {
	readonly retry: boolean;
	constructor(retry = false) {
		super("会话详情已失效");
		this.retry = retry;
	}
}

export type SessionDetailFetchOptions = { background?: boolean; signal: AbortSignal };

export type SessionDetailCacheOptions = {
	capacity?: number;
	/** 串行预载两项之间的让路间隔（ms），对齐桌面端 20ms 节流。 */
	paceMs?: number;
	isForegroundBusy?: () => boolean;
	waitForForegroundIdle?: () => Promise<void>;
	sleep?: (ms: number) => Promise<void>;
};

const defaultSleep = (ms: number): Promise<void> =>
	ms <= 0 ? Promise.resolve() : new Promise((resolve) => setTimeout(resolve, ms));

function rowSignature(row: SessionRow): string {
	return `${row.updatedAt ?? ""}|${row.running ? "1" : "0"}`;
}

/**
 * 标签页内存缓存：
 * - 后台预载串行（并发=1）并带节流间隔，检测到前台请求时立即让路，避免占满浏览器 HTTP/1.1 同源连接池；
 * - 悬停/聚焦预取优先插到队列头部；
 * - 列表元数据变更时仅标脏而不清空旧缓存，切页仍可 0ms 首屏绘制并触发单次刷新。
 */
export class SessionDetailCache {
	private readonly entries = new Map<string, SessionDetail>();
	private readonly entryStale = new Map<string, boolean>();
	private readonly queueSnapshots = new Map<string, InboxSnapshot>();
	private readonly rowSignatures = new Map<string, string>();
	private readonly pending = new Map<
		string,
		{ task: Promise<SessionDetail>; revision: object; controller: AbortController }
	>();
	private readonly revisions = new Map<string, object>();
	private readonly fetchDetail: (id: string, options?: SessionDetailFetchOptions) => Promise<SessionDetail>;
	private readonly capacity: number;
	private readonly paceMs: number;
	private readonly isForegroundBusyFn?: () => boolean;
	private readonly waitForForegroundIdleFn?: () => Promise<void>;
	private readonly sleepFn: (ms: number) => Promise<void>;
	private validIds?: Set<string>;
	private activeForegroundLoads = 0;
	private readonly foregroundLoadWaiters = new Set<() => void>();
	private preloadQueue: string[] = [];
	private readonly preloadQueued = new Set<string>();
	private draining = false;
	private drainDoneWaiters: (() => void)[] = [];

	constructor(
		fetchDetail: (id: string, options?: SessionDetailFetchOptions) => Promise<SessionDetail>,
		capacityOrOptions: number | SessionDetailCacheOptions = 20,
	) {
		this.fetchDetail = fetchDetail;
		if (typeof capacityOrOptions === "number") {
			this.capacity = capacityOrOptions;
			this.paceMs = 0;
			this.sleepFn = defaultSleep;
		} else {
			this.capacity = capacityOrOptions.capacity ?? 20;
			this.paceMs = capacityOrOptions.paceMs ?? 0;
			this.isForegroundBusyFn = capacityOrOptions.isForegroundBusy;
			this.waitForForegroundIdleFn = capacityOrOptions.waitForForegroundIdle;
			this.sleepFn = capacityOrOptions.sleep ?? defaultSleep;
		}
	}

	peek(id: string | undefined): SessionDetail | undefined {
		if (!id) return;
		const value = this.entries.get(id);
		if (value) {
			this.entries.delete(id);
			this.entries.set(id, value);
		}
		return value;
	}

	has(id: string): boolean {
		return this.entries.has(id);
	}

	isFresh(id: string): boolean {
		return this.entries.has(id) && this.entryStale.get(id) !== true;
	}

	/** 只读遍历当前已预载的会话详情快照，不改动 LRU 访问顺序。 */
	snapshotDetails(): ReadonlyMap<string, SessionDetail> {
		return this.entries;
	}

	put(value: SessionDetail): SessionDetail {
		const latest = this.queueSnapshots.get(value.id);
		const merged = latest && latest.version > value.queue.version ? { ...value, queue: latest } : value;
		this.rememberQueue(value.id, merged.queue);
		this.revisions.set(value.id, {});
		this.entries.delete(value.id);
		this.entries.set(value.id, merged);
		this.entryStale.set(value.id, false);
		this.evictOldest();
		return merged;
	}

	private rememberQueue(id: string, queue: InboxSnapshot): void {
		this.queueSnapshots.delete(id);
		this.queueSnapshots.set(id, queue);
		if (this.queueSnapshots.size > this.capacity) {
			this.queueSnapshots.delete(this.queueSnapshots.keys().next().value!);
		}
	}

	applyQueue(id: string, queue: InboxSnapshot): boolean {
		const previous = this.queueSnapshots.get(id);
		if (previous && queue.version < previous.version) return false;
		this.rememberQueue(id, queue);
		const detail = this.entries.get(id);
		if (detail) this.patch({ ...detail, queue });
		return true;
	}

	resetQueue(id: string): void {
		this.queueSnapshots.delete(id);
	}

	/** 变更事件可以先于列表快照到达；保留首屏数据，同时废弃旧请求。 */
	markStale(id: string, cancelPending = false): void {
		if (this.entries.has(id)) this.entryStale.set(id, true);
		const pending = this.pending.get(id);
		if (!pending) return;
		this.revisions.set(id, {});
		if (cancelPending) {
			this.pending.delete(id);
			pending.controller.abort();
		}
	}

	/** 实时补丁只修正当前画面并标记未校验完整快照，不打断已在途的全量读取。 */
	patch(value: SessionDetail): void {
		const queue = this.queueSnapshots.get(value.id);
		this.entries.delete(value.id);
		this.entries.set(value.id, queue && queue !== value.queue ? { ...value, queue } : value);
		this.entryStale.set(value.id, true);
		this.evictOldest();
	}

	private evictOldest(): void {
		while (this.entries.size > this.capacity) {
			const oldest = this.entries.keys().next().value!;
			this.entries.delete(oldest);
			this.entryStale.delete(oldest);
			if (!this.pending.has(oldest)) this.revisions.delete(oldest);
		}
	}

	remove(id: string): void {
		this.pending.get(id)?.controller.abort();
		this.entries.delete(id);
		this.entryStale.delete(id);
		this.queueSnapshots.delete(id);
		this.revisions.delete(id);
		this.pending.delete(id);
		this.rowSignatures.delete(id);
		if (this.preloadQueued.delete(id)) {
			this.preloadQueue = this.preloadQueue.filter((item) => item !== id);
		}
	}

	private beginForegroundLoad(): () => void {
		this.activeForegroundLoads++;
		let settled = false;
		return () => {
			if (settled) return;
			settled = true;
			this.activeForegroundLoads = Math.max(0, this.activeForegroundLoads - 1);
			if (this.activeForegroundLoads === 0 && this.foregroundLoadWaiters.size > 0) {
				const waiters = [...this.foregroundLoadWaiters];
				this.foregroundLoadWaiters.clear();
				for (const resolve of waiters) resolve();
			}
		};
	}

	private loadInternal(id: string, fresh: boolean, background: boolean): Promise<SessionDetail> {
		const pending = this.pending.get(id);
		if (pending) {
			if (fresh && this.revisions.get(id) !== pending.revision) {
				return pending.task.then(
					() => this.loadInternal(id, true, background),
					(cause: unknown) => {
						if (!(cause instanceof StaleSessionDetailError && cause.retry)) throw cause;
						return this.loadInternal(id, true, background);
					},
				);
			}
			return pending.task;
		}
		const cached = this.peek(id);
		if (cached && !fresh && this.isFresh(id)) return Promise.resolve(cached);
		const revision = {};
		this.revisions.set(id, revision);
		const controller = new AbortController();
		const request = this.fetchDetail(id, { background, signal: controller.signal })
			.then(
				(value) => {
					if (controller.signal.aborted) throw new StaleSessionDetailError();
					if (value.id !== id) throw new Error("会话 ID 与请求不一致");
					if (this.revisions.get(id) === revision) return this.put(value);
					const current = this.peek(id);
					if (current && this.isFresh(id)) return current;
					throw new StaleSessionDetailError(!controller.signal.aborted);
				},
				(cause: unknown) => {
					if (controller.signal.aborted) throw new StaleSessionDetailError();
					if (this.revisions.get(id) !== revision && !this.isFresh(id)) throw new StaleSessionDetailError(true);
					throw cause;
				},
			)
			.finally(() => {
				if (this.pending.get(id)?.task === request) this.pending.delete(id);
				if (!this.entries.has(id) && !this.pending.has(id)) this.revisions.delete(id);
			});
		this.pending.set(id, { task: request, revision, controller });
		return request;
	}

	async load(id: string, fresh = false, options?: { signal?: AbortSignal }): Promise<SessionDetail> {
		const signal = options?.signal;
		if (signal?.aborted) throw new StaleSessionDetailError(false);
		if (!fresh && !this.pending.has(id)) {
			const cached = this.peek(id);
			if (cached && this.isFresh(id)) return Promise.resolve(cached);
		}
		const release = this.beginForegroundLoad();
		const maxRetries = 4;
		let attempts = 0;
		try {
			for (;;) {
				if (signal?.aborted) throw new StaleSessionDetailError(false);
				try {
					const result = await this.loadInternal(id, fresh, false);
					if (signal?.aborted) throw new StaleSessionDetailError(false);
					return result;
				} catch (cause) {
					if (signal?.aborted) throw new StaleSessionDetailError(false);
					if (!(cause instanceof StaleSessionDetailError && cause.retry) || ++attempts > maxRetries) throw cause;
				}
			}
		} finally {
			release();
		}
	}

	private enqueueBackground(id: string, prioritize: boolean): boolean {
		if (this.validIds && !this.validIds.has(id)) return false;
		if (this.isFresh(id) || this.pending.has(id)) return false;
		if (this.preloadQueued.has(id)) {
			if (prioritize && this.preloadQueue[0] !== id) {
				this.preloadQueue = [id, ...this.preloadQueue.filter((item) => item !== id)];
			}
			return true;
		}
		this.preloadQueued.add(id);
		if (prioritize) this.preloadQueue.unshift(id);
		else this.preloadQueue.push(id);
		return true;
	}

	private waitForDrain(): Promise<void> {
		if (!this.draining && this.preloadQueue.length === 0) return Promise.resolve();
		return new Promise((resolve) => {
			this.drainDoneWaiters.push(resolve);
		});
	}

	private async waitUntilIdleForBackground(): Promise<void> {
		while (this.activeForegroundLoads > 0 || this.isForegroundBusyFn?.() === true) {
			if (this.activeForegroundLoads > 0) {
				await new Promise<void>((resolve) => {
					this.foregroundLoadWaiters.add(resolve);
				});
			} else if (this.waitForForegroundIdleFn) {
				await this.waitForForegroundIdleFn();
			} else {
				await this.sleepFn(this.paceMs > 0 ? this.paceMs : 1);
			}
		}
	}

	private ensureDrain(): void {
		if (this.draining || this.preloadQueue.length === 0) return;
		this.draining = true;
		void (async () => {
			try {
				while (this.preloadQueue.length > 0) {
					await this.waitUntilIdleForBackground();
					if (this.activeForegroundLoads > 0 || this.isForegroundBusyFn?.()) continue;
					const id = this.preloadQueue.shift();
					if (!id) break;
					this.preloadQueued.delete(id);
					if ((this.validIds && !this.validIds.has(id)) || this.isFresh(id) || this.pending.has(id)) {
						continue;
					}
					try {
						await this.loadInternal(id, this.entries.has(id), true);
					} catch {
						/* 单项预载失败不得阻断后续队列。 */
					}
					if (this.preloadQueue.length > 0 && this.paceMs > 0) {
						await this.sleepFn(this.paceMs);
					}
				}
			} finally {
				this.draining = false;
				const waiters = this.drainDoneWaiters;
				this.drainDoneWaiters = [];
				for (const resolve of waiters) resolve();
			}
		})();
	}

	/** 后台串行预载会话列表，按顺序排队并主动让路给前台请求。 */
	preload(ids: readonly string[]): Promise<void> {
		for (const id of ids) this.enqueueBackground(id, false);
		this.ensureDrain();
		return this.waitForDrain();
	}

	/** 侧边栏悬停/聚焦预取：若未命中新鲜缓存，插队到后台预载队列首位。 */
	prefetch(id: string): Promise<void> {
		this.enqueueBackground(id, true);
		this.ensureDrain();
		return this.waitForDrain();
	}

	reconcile(rows: readonly SessionRow[]): void {
		const ids = new Set<string>();
		for (const row of rows) {
			ids.add(row.id);
			const nextSig = rowSignature(row);
			const prevSig = this.rowSignatures.get(row.id);
			this.rowSignatures.set(row.id, nextSig);
			if (prevSig !== undefined && prevSig !== nextSig) this.markStale(row.id);
		}
		// 尚未出现在列表里的新建会话可以已有详情请求。只删除从已知列表消失的 ID。
		for (const id of this.validIds ?? []) if (!ids.has(id)) this.remove(id);
		this.validIds = ids;
		for (const id of [...this.rowSignatures.keys()]) if (!ids.has(id)) this.rowSignatures.delete(id);
		if (this.preloadQueue.length > 0) {
			this.preloadQueue = this.preloadQueue.filter((id) => {
				const keep = ids.has(id);
				if (!keep) this.preloadQueued.delete(id);
				return keep;
			});
		}
	}
}
