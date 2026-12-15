import { ApiFailure } from "./api.ts";
import type { SessionDetail } from "./web-state.ts";

const SNAPSHOT_RETRY_DELAYS = [500, 1_000, 2_000];

type SessionDetailSyncOptions = {
	load: (signal: AbortSignal) => Promise<SessionDetail>;
	apply: (snapshot: SessionDetail) => void;
	invalidateCache: () => void;
	setSynchronized: (synchronized: boolean) => void;
	reportError: (cause: unknown) => void;
};

/** 只有当前已确认订阅下发起并采纳的快照，才能解除会话写入锁。 */
export class SessionDetailSync {
	private ready = false;
	private synchronized = false;
	private disposed = false;
	private request?: AbortController;
	private retryTimer?: ReturnType<typeof setTimeout>;
	private readonly options: SessionDetailSyncOptions;

	constructor(options: SessionDetailSyncOptions) {
		this.options = options;
	}

	open(): void {
		if (this.ready || this.disposed) return;
		this.ready = true;
		this.invalidate();
		void this.refresh();
	}

	disconnect(): void {
		this.ready = false;
		this.invalidate();
	}

	invalidate(): void {
		this.supersede();
		this.synchronized = false;
		this.options.setSynchronized(false);
		this.options.invalidateCache();
	}

	supersede(): void {
		this.request?.abort();
		this.request = undefined;
		clearTimeout(this.retryTimer);
		this.retryTimer = undefined;
	}

	dispose(): void {
		this.disposed = true;
		this.supersede();
	}

	refresh(): Promise<void> {
		this.supersede();
		return this.read(0);
	}

	private async read(attempt: number): Promise<void> {
		if (this.disposed) return;
		const request = new AbortController();
		this.request = request;
		const readAfterSubscription = this.ready;
		const isCurrent = () => this.request === request && !request.signal.aborted;
		try {
			const snapshot = await this.options.load(request.signal);
			if (!isCurrent()) return;
			this.options.apply(snapshot);
			if (readAfterSubscription && this.ready && !this.synchronized) {
				this.synchronized = true;
				this.options.setSynchronized(true);
			}
		} catch (cause) {
			if (!isCurrent()) return;
			this.options.reportError(cause);
			const delay = SNAPSHOT_RETRY_DELAYS[attempt];
			const transient =
				!(cause instanceof ApiFailure) || cause.status === 408 || cause.status === 429 || cause.status >= 500;
			if (readAfterSubscription && this.ready && !this.synchronized && transient && delay !== undefined) {
				this.retryTimer = setTimeout(() => {
					this.retryTimer = undefined;
					void this.read(attempt + 1);
				}, delay);
			}
		} finally {
			if (this.request === request) this.request = undefined;
		}
	}
}
