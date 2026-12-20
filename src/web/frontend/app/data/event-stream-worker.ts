export const MAX_SESSIONS_PER_SHARD = 32;
const EVENT_SOURCE_CLOSED = 2;

export type WorkerIncomingMessage =
	| { type: "subscribe"; global: boolean; sessions: string[]; visible?: boolean; tabId?: string }
	| { type: "activity"; visible: boolean; activeAt: number }
	| { type: "disconnect" }
	| { type: "standby" }
	| { type: "resume" }
	| { type: "reconnect"; sessionId?: string };

export type WorkerOutgoingMessage =
	| { type: "mode"; mode: "multiplex" | "app_active" }
	| { type: "global"; name: "open" | "state" | "reset" | "error"; data?: string }
	| {
			type: "session";
			sessionId: string;
			name: "open" | "heartbeat" | "session" | "queue" | "reset" | "error";
			data?: string;
	  }
	| { type: "session_not_found"; sessionId: string; message: string };

export interface EventSourceLike {
	readonly readyState: number;
	onopen: ((event: Event) => void) | null;
	onerror: ((event: Event) => void) | null;
	addEventListener(type: string, listener: (event: Event) => void): void;
	close(): void;
}

export interface PortLike {
	postMessage(message: WorkerOutgoingMessage): void;
}

export interface CoordinatorOptions {
	fetchImpl?: typeof fetch;
	createEventSource?: (url: string) => EventSourceLike;
	debounceMs?: number;
	initialBackoffMs?: number;
	maxBackoffMs?: number;
	subscriptionTimeoutMs?: number;
	createId?: () => string;
}

function setsEqual(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
	if (a.size !== b.size) return false;
	for (const item of a) if (!b.has(item)) return false;
	return true;
}

export function parseVectorCursor(lastEventId: string): Map<string, string> {
	const map = new Map<string, string>();
	if (!lastEventId) return map;
	for (const part of lastEventId.split(",")) {
		const trimmed = part.trim();
		if (!trimmed) continue;
		const firstColon = trimmed.indexOf(":");
		if (firstColon <= 0) continue;
		const key = trimmed.slice(0, firstColon);
		const rest = trimmed.slice(firstColon + 1);
		if (rest.includes(":")) map.set(key, rest);
	}
	return map;
}

class MultiplexShard {
	readonly clientId: string;
	readonly isPrimary: boolean;
	readonly assignedSessions = new Set<string>();
	readonly desiredSessions = new Set<string>();
	confirmedSessions = new Set<string>();
	readonly lastEventIds = new Map<string, string>();
	source: EventSourceLike | null = null;
	streamReady = false;
	private subscriptionRequest?: AbortController;
	stopped = false;
	retryAttempt = 0;
	reconnectAttempt = 0;
	debounceTimer: ReturnType<typeof setTimeout> | undefined;
	retryTimer: ReturnType<typeof setTimeout> | undefined;
	reconnectTimer: ReturnType<typeof setTimeout> | undefined;

	private readonly coordinator: EventStreamCoordinator;

	constructor(coordinator: EventStreamCoordinator, clientId: string, isPrimary: boolean) {
		this.coordinator = coordinator;
		this.clientId = clientId;
		this.isPrimary = isPrimary;
	}

	forceReconnect(): void {
		if (this.stopped) return;
		if (this.reconnectTimer !== undefined) {
			clearTimeout(this.reconnectTimer);
			this.reconnectTimer = undefined;
		}
		this.disconnectStream();
		if (this.source) {
			this.source.close();
			this.source = null;
		}
		this.ensureConnected();
	}

	private invalidateStream(): void {
		this.streamReady = false;
		const request = this.subscriptionRequest;
		this.subscriptionRequest = undefined;
		request?.abort();
		this.clearDebounceTimer();
		this.clearRetryTimer();
	}

	private disconnectStream(): void {
		this.invalidateStream();
		if (this.isPrimary) this.coordinator.broadcastGlobal("error");
		for (const sid of this.assignedSessions) this.coordinator.broadcastSession(sid, "error");
	}

	ensureConnected(): void {
		if (this.stopped || this.source || this.reconnectTimer !== undefined) return;
		const source = this.coordinator.createEventSource(
			`/api/events/stream?clientId=${encodeURIComponent(this.clientId)}`,
		);
		this.source = source;
		source.onopen = () => {
			if (this.stopped || this.source !== source) return;
			if (this.isPrimary) this.coordinator.broadcastGlobal("open");
		};
		source.onerror = () => {
			if (this.stopped || this.source !== source) return;
			this.disconnectStream();
			if (source.readyState === EVENT_SOURCE_CLOSED) {
				source.close();
				this.source = null;
				this.scheduleReconnect();
			}
		};
		source.addEventListener("heartbeat", (event) => {
			if (this.stopped || this.source !== source) return;
			this.recordVectorCursor(event);
			for (const sid of this.assignedSessions) this.coordinator.broadcastSession(sid, "heartbeat");
		});
		source.addEventListener("state", (event) => {
			if (this.stopped || this.source !== source) return;
			this.recordVectorCursor(event);
			const data = (event as MessageEvent).data as string | undefined;
			if (data) {
				try {
					const parsed = JSON.parse(data) as {
						type?: string;
						mode?: string;
						subscribedSessions?: string[];
					};
					if (parsed?.type === "stream_ready") {
						this.streamReady = true;
						this.reconnectAttempt = 0;
						this.confirmedSessions = new Set(
							Array.isArray(parsed.subscribedSessions) ? parsed.subscribedSessions : [],
						);
						this.clearRetryTimer();
						this.retryAttempt = 0;
						for (const sid of this.confirmedSessions) {
							this.coordinator.broadcastSession(sid, "open");
						}
						this.scheduleSync(0);
						return;
					}
					if (parsed?.type === "channel_mode_changed") {
						if (parsed.mode === "app_active") {
							this.coordinator.enterAppActive();
							return;
						}
					}
					if (parsed?.type === "capture_started") {
						if (this.isPrimary) this.coordinator.handleCaptureStarted("state", data);
						return;
					}
					if (
						parsed?.type === "capture_ready" ||
						parsed?.type === "capture_oversized" ||
						parsed?.type === "capture_blocked" ||
						parsed?.type === "capture_failed"
					) {
						if (this.isPrimary) this.coordinator.deliverGlobalToActivePort("state", data);
						return;
					}
				} catch {
					/* 非结构化状态帧按普通全局事件分发。 */
				}
			}
			if (this.isPrimary) this.coordinator.broadcastGlobal("state", data);
		});
		source.addEventListener("session", (event) => {
			if (this.stopped || this.source !== source) return;
			this.recordVectorCursor(event);
			try {
				const payload = JSON.parse((event as MessageEvent).data) as {
					sessionId?: string;
					event?: unknown;
				};
				if (typeof payload?.sessionId === "string" && payload.event !== undefined) {
					this.coordinator.broadcastSession(payload.sessionId, "session", JSON.stringify(payload.event));
				}
			} catch {
				/* 忽略损坏帧，等待后续重放或刷新。 */
			}
		});
		source.addEventListener("queue", (event) => {
			if (this.stopped || this.source !== source) return;
			this.recordVectorCursor(event);
			try {
				const payload = JSON.parse((event as MessageEvent).data) as {
					sessionId?: string;
					queue?: unknown;
				};
				if (typeof payload?.sessionId === "string" && payload.queue !== undefined) {
					this.coordinator.broadcastSession(payload.sessionId, "queue", JSON.stringify(payload.queue));
				}
			} catch {
				/* 忽略损坏帧。 */
			}
		});
		source.addEventListener("reset", (event) => {
			if (this.stopped || this.source !== source) return;
			this.recordVectorCursor(event);
			try {
				const payload = JSON.parse((event as MessageEvent).data ?? "{}") as {
					scope?: string;
					sessionId?: string;
				};
				if (payload.scope === "session" && typeof payload.sessionId === "string") {
					this.coordinator.broadcastSession(payload.sessionId, "reset");
					return;
				}
			} catch {
				/* 默认按全局与分片内会话重置。 */
			}
			if (this.isPrimary) this.coordinator.broadcastGlobal("reset");
			for (const sid of this.assignedSessions) this.coordinator.broadcastSession(sid, "reset");
		});
	}

	private scheduleReconnect(): void {
		if (this.stopped || this.reconnectTimer !== undefined) return;
		const delay = Math.min(
			this.coordinator.maxBackoffMs,
			this.coordinator.initialBackoffMs * 2 ** this.reconnectAttempt,
		);
		this.reconnectAttempt++;
		this.reconnectTimer = setTimeout(() => {
			this.reconnectTimer = undefined;
			this.coordinator.recheckCapabilities();
		}, delay);
	}

	private recordVectorCursor(event: Event): void {
		const rawId = (event as MessageEvent).lastEventId;
		if (typeof rawId !== "string" || !rawId) return;
		for (const [key, cursor] of parseVectorCursor(rawId)) {
			this.lastEventIds.set(key, cursor);
		}
	}

	clearDebounceTimer(): void {
		if (this.debounceTimer !== undefined) {
			clearTimeout(this.debounceTimer);
			this.debounceTimer = undefined;
		}
	}

	clearRetryTimer(): void {
		if (this.retryTimer !== undefined) {
			clearTimeout(this.retryTimer);
			this.retryTimer = undefined;
		}
	}

	scheduleSync(delayMs = this.coordinator.debounceMs): void {
		if (this.stopped) return;
		this.clearDebounceTimer();
		if (delayMs <= 0) {
			void this.syncSubscriptions();
			return;
		}
		this.debounceTimer = setTimeout(() => {
			this.debounceTimer = undefined;
			void this.syncSubscriptions();
		}, delayMs);
	}

	async syncSubscriptions(): Promise<void> {
		if (this.stopped || !this.streamReady || this.subscriptionRequest) return;
		if (setsEqual(this.desiredSessions, this.confirmedSessions)) return;

		// 请求归属发起时的连接；断开时先释放请求槽，再取消旧请求。
		const request = new AbortController();
		this.subscriptionRequest = request;
		const timeout = setTimeout(() => request.abort(), this.coordinator.subscriptionTimeoutMs);
		request.signal.addEventListener("abort", () => clearTimeout(timeout), { once: true });
		this.clearRetryTimer();
		const target = [...this.desiredSessions];
		const lastEventIds: Record<string, string> = {};
		for (const sid of target) {
			if (!this.confirmedSessions.has(sid)) {
				const cursor = this.lastEventIds.get(sid);
				if (cursor) lastEventIds[sid] = cursor;
			}
		}

		type SyncOutcome =
			| { kind: "ok"; subscribed: string[] }
			| { kind: "not_found"; sessionId: string; message: string }
			| { kind: "app_active" }
			| { kind: "transient" };

		let outcome: SyncOutcome = { kind: "transient" };
		try {
			const response = await this.coordinator.fetchImpl(
				`/api/events/stream/${encodeURIComponent(this.clientId)}/subscriptions`,
				{
					method: "PUT",
					signal: request.signal,
					cache: "no-store",
					credentials: "same-origin",
					headers: {
						"Content-Type": "application/json",
						"X-CST-Web-Request": "1",
						"Idempotency-Key": this.coordinator.createId(),
					},
					body: JSON.stringify({ sessions: target, lastEventIds }),
				},
			);
			const data = (await response.json().catch(() => null)) as {
				subscribedSessions?: string[];
				error?: { code?: string; message?: string; sessionId?: string };
			} | null;

			request.signal.throwIfAborted();
			if (response.ok && Array.isArray(data?.subscribedSessions)) {
				outcome = { kind: "ok", subscribed: data.subscribedSessions };
			} else if (
				response.status === 404 &&
				data?.error?.code === "session_not_found" &&
				data.error.sessionId &&
				target.includes(data.error.sessionId)
			) {
				outcome = {
					kind: "not_found",
					sessionId: data.error.sessionId,
					message: data?.error?.message ?? "订阅的会话不存在",
				};
			} else if (response.status === 403 && data?.error?.code === "web_mode_inactive") {
				outcome = { kind: "app_active" };
			} else {
				outcome = { kind: "transient" };
			}
		} catch {
			outcome = { kind: "transient" };
		} finally {
			clearTimeout(timeout);
		}

		if (this.subscriptionRequest !== request) return;
		this.subscriptionRequest = undefined;

		if (outcome.kind === "ok") {
			const previousConfirmed = this.confirmedSessions;
			this.confirmedSessions = new Set(outcome.subscribed);
			this.retryAttempt = 0;
			for (const sid of this.confirmedSessions) {
				if (!previousConfirmed.has(sid)) {
					this.coordinator.broadcastSession(sid, "open");
				}
			}
			if (!setsEqual(this.desiredSessions, this.confirmedSessions)) {
				void this.syncSubscriptions();
			}
			return;
		}

		if (outcome.kind === "not_found") {
			if (this.desiredSessions.has(outcome.sessionId)) {
				this.coordinator.rejectSession(outcome.sessionId, outcome.message);
			}
			if (!setsEqual(this.desiredSessions, this.confirmedSessions)) {
				void this.syncSubscriptions();
			}
			return;
		}

		if (outcome.kind === "app_active") {
			this.coordinator.enterAppActive();
			return;
		}

		// Transient failure (network error, 5xx, 429, 409): schedule bounded exponential backoff
		const delay = Math.min(this.coordinator.maxBackoffMs, this.coordinator.initialBackoffMs * 2 ** this.retryAttempt);
		this.retryAttempt++;
		this.clearRetryTimer();
		this.retryTimer = setTimeout(() => {
			this.retryTimer = undefined;
			void this.syncSubscriptions();
		}, delay);
	}

	stop(): void {
		this.stopped = true;
		this.invalidateStream();
		if (this.reconnectTimer !== undefined) {
			clearTimeout(this.reconnectTimer);
			this.reconnectTimer = undefined;
		}
		if (this.source) {
			this.source.close();
			this.source = null;
		}
	}
}

type PortSubscription = {
	global: boolean;
	sessions: Set<string>;
	visible: boolean;
	activeAt: number;
	tabId?: string;
};

export class EventStreamCoordinator {
	readonly fetchImpl: typeof fetch;
	readonly createEventSource: (url: string) => EventSourceLike;
	readonly debounceMs: number;
	readonly initialBackoffMs: number;
	readonly maxBackoffMs: number;
	readonly subscriptionTimeoutMs: number;
	readonly createId: () => string;

	private mode: "unprobed" | "probing" | "multiplex" | "app_active" = "unprobed";
	private probeAttempt = 0;
	private probeTimer: ReturnType<typeof setTimeout> | undefined;
	private probeRequest?: AbortController;
	private readonly ports = new Map<PortLike, PortSubscription>();
	private readonly shards: MultiplexShard[] = [];
	private readonly rejectedSessions = new Set<string>();
	private readonly captureOriginTabs = new Map<string, string>();
	private readonly pendingCaptureEvents: Array<{
		name: "open" | "state" | "reset" | "error";
		data?: string;
		captureId?: string;
		originTabId?: string;
		receivedAt: number;
	}> = [];

	constructor(options: CoordinatorOptions = {}) {
		this.fetchImpl = options.fetchImpl ?? ((...args) => fetch(...args));
		this.createEventSource = options.createEventSource ?? ((url) => new EventSource(url));
		this.debounceMs = options.debounceMs ?? 40;
		this.initialBackoffMs = options.initialBackoffMs ?? 250;
		this.maxBackoffMs = options.maxBackoffMs ?? 5000;
		this.subscriptionTimeoutMs = options.subscriptionTimeoutMs ?? 15_000;
		this.createId = options.createId ?? (() => crypto.randomUUID());
	}

	get currentMode(): string {
		return this.mode;
	}

	get activeShardCount(): number {
		return this.shards.length;
	}

	updatePort(port: PortLike, global: boolean, sessions: readonly string[], visible?: boolean, tabId?: string): void {
		const prev = this.ports.get(port);
		const previousSessions = prev?.sessions;
		const validSessions = new Set(sessions.filter((s) => typeof s === "string" && s.length > 0));
		const nextVisible = visible ?? prev?.visible ?? true;
		this.ports.set(port, {
			global,
			sessions: validSessions,
			visible: nextVisible,
			activeAt: prev?.activeAt ?? Date.now(),
			tabId: tabId ?? prev?.tabId,
		});

		// Clear rejected status for any session that is no longer subscribed by any port
		for (const rejected of [...this.rejectedSessions]) {
			if (!this.isSessionRequestedByAnyPort(rejected)) {
				this.rejectedSessions.delete(rejected);
			}
		}

		if (!this.hasAnySubscriptions()) {
			this.stopAllShards();
			return;
		}

		if (this.mode === "app_active") {
			port.postMessage({ type: "mode", mode: this.mode });
			return;
		}

		if (this.mode === "unprobed") {
			void this.probeCapabilities();
			return;
		}

		if (this.mode === "multiplex") {
			port.postMessage({ type: "mode", mode: "multiplex" });
			this.reconcileShards();
			for (const sid of validSessions) {
				const wasSubscribed = previousSessions?.has(sid) ?? false;
				if (!wasSubscribed && this.shards.some((s) => s.streamReady && s.confirmedSessions.has(sid))) {
					port.postMessage({ type: "session", sessionId: sid, name: "open" });
				}
			}
			if (global && nextVisible) {
				this.flushPendingCaptureEvents();
			}
		}
	}

	updatePortActivity(port: PortLike, visible: boolean, activeAt: number): void {
		const sub = this.ports.get(port);
		if (!sub) return;
		sub.visible = visible;
		if (Number.isFinite(activeAt) && activeAt >= sub.activeAt) {
			sub.activeAt = activeAt;
		}
		if (visible && sub.global) {
			this.flushPendingCaptureEvents();
		}
	}

	removePort(port: PortLike): void {
		this.ports.delete(port);
		for (const rejected of [...this.rejectedSessions]) {
			if (!this.isSessionRequestedByAnyPort(rejected)) {
				this.rejectedSessions.delete(rejected);
			}
		}
		if (!this.hasAnySubscriptions()) {
			this.stopAllShards();
			return;
		}
		if (this.mode === "multiplex") {
			this.reconcileShards();
		}
	}

	resumeFromStandby(): void {
		if (this.mode === "app_active" || this.mode === "unprobed") {
			this.mode = "unprobed";
			if (this.hasAnySubscriptions()) {
				void this.probeCapabilities();
			}
		}
	}

	forceReconnect(sessionId?: string): void {
		if (this.mode === "app_active") return;
		if (this.mode === "unprobed") {
			if (this.hasAnySubscriptions()) void this.probeCapabilities();
			return;
		}
		const targets = sessionId
			? this.shards.filter((s) => s.assignedSessions.has(sessionId) || s.desiredSessions.has(sessionId))
			: this.shards;
		const effective = targets.length > 0 ? targets : this.shards.slice(0, 1);
		for (const shard of effective) {
			shard.forceReconnect();
		}
	}

	recheckCapabilities(): void {
		if (this.mode === "multiplex") this.mode = "unprobed";
		if (this.mode === "unprobed" && this.hasAnySubscriptions()) {
			void this.probeCapabilities();
		}
	}

	private hasAnySubscriptions(): boolean {
		for (const sub of this.ports.values()) {
			if (sub.global || sub.sessions.size > 0) return true;
		}
		return false;
	}

	private isSessionRequestedByAnyPort(sessionId: string): boolean {
		for (const sub of this.ports.values()) {
			if (sub.sessions.has(sessionId)) return true;
		}
		return false;
	}

	private async probeCapabilities(): Promise<void> {
		if (this.mode !== "unprobed") return;
		this.mode = "probing";
		if (this.probeTimer !== undefined) {
			clearTimeout(this.probeTimer);
			this.probeTimer = undefined;
		}

		const request = new AbortController();
		this.probeRequest = request;
		const timeout = setTimeout(() => request.abort(), this.subscriptionTimeoutMs);
		request.signal.addEventListener("abort", () => clearTimeout(timeout), { once: true });
		try {
			const response = await this.fetchImpl("/api/events/capabilities", {
				method: "GET",
				signal: request.signal,
				cache: "no-store",
				credentials: "same-origin",
			});
			const data = (await response.json().catch(() => null)) as {
				stage?: string;
				channelMode?: string;
				multiplexStream?: boolean;
				error?: { code?: string };
			} | null;

			if (this.mode !== "probing" || this.probeRequest !== request) return;
			request.signal.throwIfAborted();
			if (
				(response.status === 403 && data?.error?.code === "web_mode_inactive") ||
				data?.stage === "app_active" ||
				data?.channelMode === "app_active"
			) {
				this.probeAttempt = 0;
				this.enterAppActive();
				return;
			}

			if (response.ok && data?.multiplexStream === true) {
				this.probeAttempt = 0;
				this.mode = "multiplex";
				this.broadcastMode("multiplex");
				if (this.hasAnySubscriptions()) {
					this.reconcileShards();
				}
				return;
			}
		} catch {
			/* 网络错误按退避重试状态探测。 */
		} finally {
			clearTimeout(timeout);
			if (this.probeRequest === request) this.probeRequest = undefined;
		}

		if (this.mode !== "probing" || this.probeRequest) return;
		// Transient failure on the capability probe: notify error & schedule retry backoff
		this.mode = "unprobed";
		this.broadcastGlobal("error");
		for (const sub of this.ports.values()) {
			for (const sid of sub.sessions) {
				this.broadcastSession(sid, "error");
			}
		}
		const delay = Math.min(this.maxBackoffMs, this.initialBackoffMs * 2 ** this.probeAttempt);
		this.probeAttempt++;
		this.probeTimer = setTimeout(() => {
			this.probeTimer = undefined;
			if (this.mode === "unprobed" && this.hasAnySubscriptions()) {
				void this.probeCapabilities();
			}
		}, delay);
	}

	enterAppActive(): void {
		this.mode = "app_active";
		if (this.probeTimer !== undefined) {
			clearTimeout(this.probeTimer);
			this.probeTimer = undefined;
		}
		this.stopAllShards();
		this.broadcastMode("app_active");
	}

	rejectSession(sessionId: string, message: string): void {
		this.rejectedSessions.add(sessionId);
		for (const [port, sub] of this.ports) {
			if (sub.sessions.has(sessionId)) {
				port.postMessage({ type: "session_not_found", sessionId, message });
			}
		}
		for (const shard of this.shards) {
			shard.assignedSessions.delete(sessionId);
			shard.desiredSessions.delete(sessionId);
		}
	}

	private reconcileShards(): void {
		let wantGlobal = false;
		const wantedSessions = new Set<string>();
		for (const sub of this.ports.values()) {
			if (sub.global) wantGlobal = true;
			for (const sid of sub.sessions) {
				if (!this.rejectedSessions.has(sid)) {
					wantedSessions.add(sid);
				}
			}
		}

		if (!wantGlobal && wantedSessions.size === 0) {
			this.stopAllShards();
			return;
		}

		if (this.shards.length === 0) {
			this.shards.push(new MultiplexShard(this, this.createId(), true));
		}

		// 1. Remove unassigned sessions from existing shards
		for (const shard of this.shards) {
			for (const sid of [...shard.assignedSessions]) {
				if (!wantedSessions.has(sid)) {
					shard.assignedSessions.delete(sid);
					shard.desiredSessions.delete(sid);
				}
			}
		}

		// 2. Assign newly requested sessions to shards with capacity (< 32)
		for (const sid of wantedSessions) {
			const alreadyAssigned = this.shards.some((s) => s.assignedSessions.has(sid));
			if (alreadyAssigned) continue;
			let targetShard = this.shards.find((s) => s.assignedSessions.size < MAX_SESSIONS_PER_SHARD);
			if (!targetShard) {
				targetShard = new MultiplexShard(this, this.createId(), false);
				this.shards.push(targetShard);
			}
			targetShard.assignedSessions.add(sid);
			targetShard.desiredSessions.add(sid);
		}

		// 3. Reclaim empty secondary shards, connect active shards, and schedule subscription sync
		for (let i = this.shards.length - 1; i >= 0; i--) {
			const shard = this.shards[i]!;
			if (!shard.isPrimary && shard.assignedSessions.size === 0) {
				shard.stop();
				this.shards.splice(i, 1);
				continue;
			}
			shard.ensureConnected();
			if (shard.streamReady) {
				shard.scheduleSync();
			}
		}
	}

	private stopAllShards(): void {
		this.probeRequest?.abort();
		this.probeRequest = undefined;
		if (this.mode === "probing") this.mode = "unprobed";
		if (this.probeTimer !== undefined) {
			clearTimeout(this.probeTimer);
			this.probeTimer = undefined;
		}
		for (const shard of this.shards) {
			shard.stop();
		}
		this.shards.length = 0;
		this.pendingCaptureEvents.length = 0;
		this.captureOriginTabs.clear();
	}

	private broadcastMode(mode: "multiplex" | "app_active"): void {
		for (const port of this.ports.keys()) {
			port.postMessage({ type: "mode", mode });
		}
	}

	broadcastGlobal(name: "open" | "state" | "reset" | "error", data?: string): void {
		for (const [port, sub] of this.ports) {
			if (sub.global) {
				port.postMessage({ type: "global", name, data });
			}
		}
	}

	private findVisiblePortByTabId(tabId?: string): PortLike | null {
		if (!tabId || tabId === "__hidden__") return null;
		for (const [port, sub] of this.ports) {
			if (sub.global && sub.visible && sub.tabId === tabId) return port;
		}
		return null;
	}

	private findBestVisibleGlobalPort(originTabId?: string): PortLike | null {
		const exact = this.findVisiblePortByTabId(originTabId);
		if (exact) return exact;
		let bestPort: PortLike | null = null;
		let bestActiveAt = -1;
		for (const [port, sub] of this.ports) {
			if (!sub.global || !sub.visible) continue;
			if (bestPort === null || sub.activeAt >= bestActiveAt) {
				bestPort = port;
				bestActiveAt = sub.activeAt;
			}
		}
		return bestPort;
	}

	handleCaptureStarted(name: "open" | "state" | "reset" | "error", data?: string): void {
		let captureId: string | undefined;
		if (data) {
			try {
				const parsed = JSON.parse(data) as { captureId?: unknown };
				if (typeof parsed?.captureId === "string" && parsed.captureId.length > 0) {
					captureId = parsed.captureId;
				}
			} catch {
				/* 忽略异常帧 */
			}
		}
		const bestPort = this.findBestVisibleGlobalPort();
		if (captureId) {
			const originTabId = (bestPort ? this.ports.get(bestPort)?.tabId : undefined) ?? "__hidden__";
			if (this.captureOriginTabs.size >= 64) {
				const oldest = this.captureOriginTabs.keys().next().value;
				if (oldest !== undefined) this.captureOriginTabs.delete(oldest);
			}
			this.captureOriginTabs.set(captureId, originTabId);
		}
		if (bestPort) {
			bestPort.postMessage({ type: "global", name, data });
		}
	}

	private flushPendingCaptureEvents(): void {
		if (this.pendingCaptureEvents.length === 0) return;
		const now = Date.now();
		const queued = this.pendingCaptureEvents.splice(0, this.pendingCaptureEvents.length);
		for (const item of queued) {
			if (now - item.receivedAt > 5 * 60_000) continue;
			const targetPort = this.findBestVisibleGlobalPort(item.originTabId);
			if (!targetPort) {
				this.pendingCaptureEvents.push(item);
				continue;
			}
			targetPort.postMessage({ type: "global", name: item.name, data: item.data });
		}
	}

	deliverGlobalToActivePort(name: "open" | "state" | "reset" | "error", data?: string): void {
		let captureId: string | undefined;
		let originTabId: string | undefined;
		let enrichedData = data;
		if (data) {
			try {
				const parsed = JSON.parse(data) as Record<string, unknown>;
				if (typeof parsed?.captureId === "string" && parsed.captureId.length > 0) {
					captureId = parsed.captureId;
				}
				if (typeof parsed?.originTabId === "string" && parsed.originTabId.length > 0) {
					originTabId = parsed.originTabId;
				} else if (captureId) {
					const recorded = this.captureOriginTabs.get(captureId);
					if (recorded) {
						originTabId = recorded;
						parsed.originTabId = recorded;
						enrichedData = JSON.stringify(parsed);
					}
				}
				if (captureId) {
					this.captureOriginTabs.delete(captureId);
				}
			} catch {
				/* 非 JSON 负载按普通事件排队 */
			}
		}

		const bestPort = this.findBestVisibleGlobalPort(originTabId);
		if (bestPort) {
			bestPort.postMessage({ type: "global", name, data: enrichedData });
			return;
		}
		// 全部标签页处于后台隐藏态时不抢先投递；缓存在协调器中，待首个可见标签页恢复后唯一投递。
		if (captureId && this.pendingCaptureEvents.some((item) => item.captureId === captureId)) {
			return;
		}
		const now = Date.now();
		while (this.pendingCaptureEvents.length >= 16) {
			this.pendingCaptureEvents.shift();
		}
		this.pendingCaptureEvents.push({
			name,
			data: enrichedData,
			captureId,
			originTabId,
			receivedAt: now,
		});
	}

	broadcastSession(
		sessionId: string,
		name: "open" | "heartbeat" | "session" | "queue" | "reset" | "error",
		data?: string,
	): void {
		for (const [port, sub] of this.ports) {
			if (sub.sessions.has(sessionId)) {
				port.postMessage({ type: "session", sessionId, name, data });
			}
		}
	}
}

// SharedWorker entry point when loaded as a browser SharedWorker
declare const self: unknown;
if (
	typeof self === "object" &&
	self !== null &&
	"onconnect" in self &&
	typeof (globalThis as { window?: unknown }).window === "undefined"
) {
	const coordinator = new EventStreamCoordinator();
	(self as { onconnect: ((event: MessageEvent) => void) | null }).onconnect = (event: MessageEvent) => {
		const port = event.ports[0];
		if (!port) return;
		const portAdapter: PortLike = {
			postMessage: (msg) => port.postMessage(msg),
		};
		port.onmessage = (msgEvent: MessageEvent<WorkerIncomingMessage>) => {
			const msg = msgEvent.data;
			if (!msg || typeof msg !== "object") return;
			if (msg.type === "subscribe") {
				coordinator.updatePort(
					portAdapter,
					!!msg.global,
					Array.isArray(msg.sessions) ? msg.sessions : [],
					typeof msg.visible === "boolean" ? msg.visible : undefined,
					typeof msg.tabId === "string" ? msg.tabId : undefined,
				);
			} else if (msg.type === "activity") {
				coordinator.updatePortActivity(portAdapter, !!msg.visible, Number(msg.activeAt));
			} else if (msg.type === "disconnect") {
				coordinator.removePort(portAdapter);
			} else if (msg.type === "standby") {
				coordinator.enterAppActive();
			} else if (msg.type === "resume") {
				coordinator.resumeFromStandby();
			} else if (msg.type === "reconnect") {
				coordinator.forceReconnect(typeof msg.sessionId === "string" ? msg.sessionId : undefined);
			}
		};
		port.start();
	};
}
