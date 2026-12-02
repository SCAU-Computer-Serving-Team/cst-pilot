export type WebLogLevel = "debug" | "info" | "warn" | "error";
export type WebLogEventName = "web.unhandled_error" | "web.worker_state" | "web.api_failure";

export type WebLogPayload = {
	level: WebLogLevel;
	eventName: WebLogEventName;
	message: string;
	sessionId?: string;
	attributes?: {
		workerShardCount?: number;
		workerState?: string;
		routePath?: string;
		httpStatus?: number;
		sourceUrl?: string;
		lineNumber?: number;
		columnNumber?: number;
	};
	error?: {
		errorKind: string;
		errorCode?: string;
		errorMessage: string;
	};
};

const WEB_LOG_ENDPOINT = "/api/logs/web";

/**
 * Sends a bounded runtime log event to `POST /api/logs/web`.
 * Silently drops failures (including `429`/`503`) and never recurses onto `/api/logs/web`.
 */
export function reportWebLog(payload: WebLogPayload, customRequest?: typeof fetch): void {
	if (!customRequest && typeof window === "undefined") return;
	if (payload.attributes?.routePath?.startsWith(WEB_LOG_ENDPOINT)) return;
	const msg = payload.message.trim();
	if (!msg) return;
	const requestFn = customRequest ?? fetch;
	try {
		void requestFn(WEB_LOG_ENDPOINT, {
			method: "POST",
			credentials: "same-origin",
			keepalive: true,
			headers: {
				"Content-Type": "application/json",
				"X-CST-Web-Request": "1",
			},
			body: JSON.stringify({
				...payload,
				message: msg.slice(0, 1024),
			}),
		}).catch(() => undefined);
	} catch {
		/* 防递归：日志上报异常一律静默丢弃。 */
	}
}

/** Attaches global browser unhandled error & promise rejection listeners (`web.unhandled_error`). */
export function attachWebLogReporter(target: EventTarget, customRequest?: typeof fetch): () => void {
	const onError = (event: Event) => {
		const errEvt = event as ErrorEvent;
		const message = typeof errEvt.message === "string" && errEvt.message.trim() ? errEvt.message : "未捕获脚本异常";
		reportWebLog(
			{
				level: "error",
				eventName: "web.unhandled_error",
				message,
				attributes: {
					sourceUrl: typeof errEvt.filename === "string" ? errEvt.filename : undefined,
					lineNumber: typeof errEvt.lineno === "number" ? errEvt.lineno : undefined,
					columnNumber: typeof errEvt.colno === "number" ? errEvt.colno : undefined,
				},
				error: {
					errorKind: "window_error",
					errorMessage: errEvt.error instanceof Error ? errEvt.error.message : message,
				},
			},
			customRequest,
		);
	};

	const onRejection = (event: Event) => {
		const rej = event as PromiseRejectionEvent;
		const reason = rej.reason;
		const detail = reason instanceof Error ? reason.message : String(reason ?? "未处理的 Promise 拒绝");
		reportWebLog(
			{
				level: "error",
				eventName: "web.unhandled_error",
				message: detail || "未处理的 Promise 拒绝",
				error: {
					errorKind: "unhandled_rejection",
					errorMessage: detail || "unhandledrejection",
				},
			},
			customRequest,
		);
	};

	target.addEventListener("error", onError);
	target.addEventListener("unhandledrejection", onRejection);
	return () => {
		target.removeEventListener("error", onError);
		target.removeEventListener("unhandledrejection", onRejection);
	};
}
