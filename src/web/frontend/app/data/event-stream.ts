import { getWebCaptureClaimantId } from "../composer/draft-images";
import {
	EventStreamCoordinator,
	type PortLike,
	type WorkerIncomingMessage,
	type WorkerOutgoingMessage,
} from "./event-stream-worker";
import { reportWebLog } from "./web-log.ts";

type GlobalEventName = "open" | "state" | "reset" | "error";
export type GlobalEventHandler = (name: GlobalEventName, event: MessageEvent | undefined) => void;

type SessionStreamEventName = "open" | "heartbeat" | "session" | "queue" | "reset" | "error" | "not_found";
export type SessionStreamHandler = (name: SessionStreamEventName, data?: string) => void;

type ChannelModeListener = (mode: "multiplex" | "app_active") => void;

class PageEventStreamClient {
	private mode: "pending" | "multiplex" | "app_active" = "pending";
	private readonly globalListeners = new Set<GlobalEventHandler>();
	private readonly sessionListeners = new Map<string, Set<SessionStreamHandler>>();
	private readonly openSessions = new Set<string>();
	private readonly modeListeners = new Set<ChannelModeListener>();

	private transportSend: ((msg: WorkerIncomingMessage) => void) | null = null;
	private lifecycleBound = false;
	private lastActivitySentAt = 0;

	private ensureTransport(): void {
		if (this.transportSend) return;
		this.bindPageLifecycle();

		if (typeof SharedWorker === "function") {
			try {
				const worker = new SharedWorker(new URL("./event-stream-worker.ts", import.meta.url), {
					type: "module",
					name: "cst-pilot-event-stream",
				});
				const port = worker.port;
				port.onmessage = (event: MessageEvent<WorkerOutgoingMessage>) => {
					this.onWorkerMessage(event.data);
				};
				port.start();
				this.transportSend = (msg) => port.postMessage(msg);
				return;
			} catch {
				reportWebLog({
					level: "warn",
					eventName: "web.worker_state",
					message: "SharedWorker 启动失败，已回退至标签页内聚合协调器",
					attributes: { workerState: "fallback_tab_coordinator", workerShardCount: 1 },
				});
			}
		}

		const coordinator = new EventStreamCoordinator();
		const localPort: PortLike = {
			postMessage: (msg) => this.onWorkerMessage(msg),
		};
		this.transportSend = (msg) => {
			if (msg.type === "subscribe") {
				coordinator.updatePort(localPort, msg.global, msg.sessions, msg.visible, msg.tabId);
			} else if (msg.type === "activity") {
				coordinator.updatePortActivity(localPort, msg.visible, msg.activeAt);
			} else if (msg.type === "disconnect") {
				coordinator.removePort(localPort);
			} else if (msg.type === "standby") {
				coordinator.enterAppActive();
			} else if (msg.type === "resume") {
				coordinator.resumeFromStandby();
			} else if (msg.type === "reconnect") {
				coordinator.forceReconnect(msg.sessionId);
			}
		};
	}

	private reportActivity(force = false): void {
		if (!this.transportSend || typeof document === "undefined") return;
		const now = Date.now();
		if (!force && now - this.lastActivitySentAt < 250) return;
		this.lastActivitySentAt = now;
		this.transportSend({
			type: "activity",
			visible: document.visibilityState === "visible",
			activeAt: now,
		});
	}

	private bindPageLifecycle(): void {
		if (this.lifecycleBound || typeof window === "undefined") return;
		this.lifecycleBound = true;
		window.addEventListener("pagehide", () => {
			this.openSessions.clear();
			this.transportSend?.({ type: "disconnect" });
		});
		window.addEventListener("pageshow", () => {
			if (this.globalListeners.size > 0 || this.sessionListeners.size > 0) {
				this.pushSubscriptionState();
			}
		});
		window.addEventListener("focus", () => this.reportActivity(true));
		document.addEventListener("visibilitychange", () => this.reportActivity(true));
		window.addEventListener("pointerdown", () => this.reportActivity(false), { passive: true });
	}

	private pushSubscriptionState(): void {
		this.ensureTransport();
		const global = this.globalListeners.size > 0;
		const sessions = [...this.sessionListeners.keys()];
		if (!global && sessions.length === 0) {
			this.transportSend?.({ type: "disconnect" });
			return;
		}
		this.transportSend?.({
			type: "subscribe",
			global,
			sessions,
			visible: typeof document === "undefined" ? true : document.visibilityState === "visible",
			tabId: getWebCaptureClaimantId(),
		});
		this.reportActivity(true);
	}

	private onWorkerMessage(msg: WorkerOutgoingMessage): void {
		if (!msg || typeof msg !== "object") return;
		if (msg.type === "mode") {
			const prev = this.mode;
			this.mode = msg.mode;
			if (msg.mode === "app_active") {
				this.openSessions.clear();
			}
			if (prev !== msg.mode) {
				reportWebLog({
					level: "info",
					eventName: "web.worker_state",
					message: `Web 事件流传输模式切换：${msg.mode}`,
					attributes: {
						workerState: msg.mode,
						workerShardCount: Math.max(1, Math.ceil(this.sessionListeners.size / 64)),
					},
				});
			}
			for (const listener of this.modeListeners) listener(msg.mode);
			return;
		}

		if (msg.type === "global") {
			if (msg.name === "reset" || msg.name === "error") {
				reportWebLog({
					level: "warn",
					eventName: "web.worker_state",
					message: msg.name === "reset" ? "Web 全局事件流触发重放重置" : "Web 全局事件流连接断开重试",
					attributes: {
						workerState: msg.name === "reset" ? "stream_reset" : "stream_disconnected",
						workerShardCount: Math.max(1, Math.ceil(this.sessionListeners.size / 64)),
					},
				});
			}
			const evt = msg.data !== undefined ? new MessageEvent(msg.name, { data: msg.data }) : undefined;
			for (const handler of this.globalListeners) {
				handler(msg.name, evt);
			}
			return;
		}

		if (msg.type === "session") {
			if (msg.name === "open") this.openSessions.add(msg.sessionId);
			else if (msg.name === "error") this.openSessions.delete(msg.sessionId);
			const listeners = this.sessionListeners.get(msg.sessionId);
			if (!listeners) return;
			for (const handler of listeners) {
				handler(msg.name, msg.data);
			}
			return;
		}

		if (msg.type === "session_not_found") {
			this.openSessions.delete(msg.sessionId);
			const listeners = this.sessionListeners.get(msg.sessionId);
			if (!listeners) return;
			for (const handler of listeners) {
				handler("not_found", msg.message);
			}
		}
	}

	subscribeGlobal(handler: GlobalEventHandler): () => void {
		this.globalListeners.add(handler);
		this.pushSubscriptionState();
		return () => {
			this.globalListeners.delete(handler);
			this.pushSubscriptionState();
		};
	}

	subscribeSession(sessionId: string, handler: SessionStreamHandler): { close: () => void; reconnect: () => void } {
		let set = this.sessionListeners.get(sessionId);
		const alreadySubscribed = Boolean(set && set.size > 0);
		if (!set) {
			set = new Set();
			this.sessionListeners.set(sessionId, set);
		}
		set.add(handler);
		this.pushSubscriptionState();
		if (alreadySubscribed && this.mode === "multiplex" && this.openSessions.has(sessionId)) {
			queueMicrotask(() => {
				if (
					this.mode === "multiplex" &&
					this.openSessions.has(sessionId) &&
					this.sessionListeners.get(sessionId)?.has(handler)
				) {
					handler("open");
				}
			});
		}
		return {
			close: () => {
				const current = this.sessionListeners.get(sessionId);
				if (current) {
					current.delete(handler);
					if (current.size === 0) {
						this.sessionListeners.delete(sessionId);
						this.openSessions.delete(sessionId);
					}
				}
				this.pushSubscriptionState();
			},
			reconnect: () => {
				this.openSessions.delete(sessionId);
				this.ensureTransport();
				this.transportSend?.({ type: "reconnect", sessionId });
				this.pushSubscriptionState();
			},
		};
	}

	subscribeMode(listener: ChannelModeListener): () => void {
		this.modeListeners.add(listener);
		return () => {
			this.modeListeners.delete(listener);
		};
	}

	enterStandby(): void {
		this.openSessions.clear();
		this.mode = "app_active";
		this.transportSend?.({ type: "standby" });
		for (const listener of this.modeListeners) listener("app_active");
	}

	resumeFromStandby(): void {
		if (this.mode === "app_active") {
			this.mode = "pending";
		}
		this.transportSend?.({ type: "resume" });
		this.pushSubscriptionState();
	}
}

let pageClient: PageEventStreamClient | undefined;
function client(): PageEventStreamClient {
	pageClient ??= new PageEventStreamClient();
	return pageClient;
}

export function subscribeGlobalEvents(handler: GlobalEventHandler): () => void {
	return client().subscribeGlobal(handler);
}

export function subscribeSessionEvents(
	sessionId: string,
	handler: SessionStreamHandler,
): { close: () => void; reconnect: () => void } {
	return client().subscribeSession(sessionId, handler);
}

export function subscribeChannelMode(listener: ChannelModeListener): () => void {
	return client().subscribeMode(listener);
}

export function enterEventStreamStandby(): void {
	client().enterStandby();
}

export function resumeEventStreamFromStandby(): void {
	client().resumeFromStandby();
}
