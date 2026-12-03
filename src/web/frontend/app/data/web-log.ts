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
const MAX_WEB_LOG_BODY_BYTES = 8000;

// Without the Unicode flag this would also match the two halves of valid emoji.
function boundedText(value: string, limit: number): string {
	return value.slice(0, limit).replace(/[\uD800-\uDFFF]/gu, "\uFFFD");
}

function encodeBoundedBody(payload: WebLogPayload, msg: string): string {
	const encoder = new TextEncoder();
	const sessionId = /^[A-Za-z0-9_-]{1,64}$/.test(payload.sessionId ?? "") ? payload.sessionId : undefined;
	const attrs = payload.attributes;
	for (const budget of [1024, 512, 256, 128]) {
		const candidate: WebLogPayload = {
			level: payload.level,
			eventName: payload.eventName,
			sessionId,
			message: boundedText(msg, budget),
			attributes: attrs
				? {
						...attrs,
						workerState: attrs.workerState === undefined ? undefined : boundedText(attrs.workerState, 64),
						routePath: attrs.routePath === undefined ? undefined : boundedText(attrs.routePath, 512),
						sourceUrl: attrs.sourceUrl === undefined ? undefined : boundedText(attrs.sourceUrl, 512),
					}
				: undefined,
			error: payload.error
				? {
						errorKind: boundedText(payload.error.errorKind, 128),
						errorCode:
							payload.error.errorCode === undefined ? undefined : boundedText(payload.error.errorCode, 64),
						errorMessage: boundedText(payload.error.errorMessage, budget),
					}
				: undefined,
		};
		const json = JSON.stringify(candidate);
		if (encoder.encode(json).byteLength <= MAX_WEB_LOG_BODY_BYTES) {
			return json;
		}
	}
	return JSON.stringify({
		level: payload.level,
		eventName: payload.eventName,
		message: boundedText(msg, 64),
		sessionId,
	});
}

/**
 * Sends a bounded runtime log event (`<= 8 KiB` UTF-8 encoded body) to `POST /api/logs/web`.
 * Silently drops failures (including `429`/`503`) and never recurses onto `/api/logs/web`.
 */
export function reportWebLog(payload: WebLogPayload, customRequest?: typeof fetch): void {
	if (!customRequest && typeof window === "undefined") return;
	if (payload.attributes?.routePath?.startsWith(WEB_LOG_ENDPOINT)) return;
	const msg = payload.message.trim();
	if (!msg) return;
	const requestFn = customRequest ?? fetch;
	try {
		const body = encodeBoundedBody(payload, msg);
		void requestFn(WEB_LOG_ENDPOINT, {
			method: "POST",
			credentials: "same-origin",
			keepalive: true,
			headers: {
				"Content-Type": "application/json",
				"X-CST-Web-Request": "1",
			},
			body,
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
		let detail = "未处理的 Promise 拒绝";
		try {
			if (reason != null) detail = reason instanceof Error ? reason.message : String(reason);
		} catch {
			// 某些拒绝值无法转换成字符串，保留固定消息。
		}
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
