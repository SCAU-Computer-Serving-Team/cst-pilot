import { reportWebLog } from "./web-log.ts";

export type ProviderEndpointMode = "single" | "multi_endpoint" | "cloudflare_template" | "managed_oauth" | "custom";

export type ProviderStatus = {
	id: string;
	name: string;
	supportsApiKey: boolean;
	supportsOAuth: boolean;
	type: string | null;
	credentialSource?: "stored" | "env" | "models_json" | null;
	requiresLogin: boolean;
	configured?: boolean;
	custom?: boolean;
	endpointMode?: ProviderEndpointMode;
	defaultBaseUrl?: string | null;
	configuredBaseUrl?: string | null;
	endpointSummary?: string | null;
	cloudflareAccountId?: string | null;
	cloudflareGatewayId?: string | null;
	apiKeyMasked?: string | null;
};

type OauthDeviceCode = {
	userCode: string;
	verificationUri: string;
	intervalSeconds: number;
	expiresInSeconds: number;
};

export type OauthPrompt = { id: string; message: string; placeholder?: string } & (
	| { type: "text" | "secret" | "manual_code" }
	| { type: "select"; options: { id: string; label: string; description?: string }[] }
);
export type OauthStatus = {
	authType?: "oauth" | "api_key";
	state: "idle" | "pending" | "succeeded" | "failed" | "cancelled";
	flowId?: string;
	revision?: number;
	deviceCode?: OauthDeviceCode;
	authUrl?: { url: string; instructions?: string };
	prompt?: OauthPrompt;
	message?: string;
	links?: { url: string; label?: string }[];
	error?: string;
};
export type AccountStatus = {
	providerId: "cstoa";
	signedIn: boolean;
	requiresLogin: boolean;
	profile: { supported: boolean; studentId: string | null; name: string | null; reason?: string };
};

/** 会话接口路径：id 统一编码，suffix 以 `/` 开头。 */
export const sessionPath = (id: string, suffix = "") => `/api/sessions/${encodeURIComponent(id)}${suffix}`;

type ApiError = { error?: { message?: string; code?: string } };
export class ApiFailure extends Error {
	readonly status: number;
	readonly code?: string;
	constructor(message: string, status: number, code?: string) {
		super(message);
		this.status = status;
		this.code = code;
	}
}

let activeForegroundRequests = 0;
const foregroundIdleWaiters = new Set<() => void>();

export function hasActiveForegroundRequests(): boolean {
	return activeForegroundRequests > 0;
}

export function waitForForegroundIdle(): Promise<void> {
	if (activeForegroundRequests === 0) return Promise.resolve();
	return new Promise((resolve) => {
		foregroundIdleWaiters.add(resolve);
	});
}

function beginForegroundRequest(): () => void {
	activeForegroundRequests++;
	let settled = false;
	return () => {
		if (settled) return;
		settled = true;
		activeForegroundRequests = Math.max(0, activeForegroundRequests - 1);
		if (activeForegroundRequests === 0 && foregroundIdleWaiters.size > 0) {
			const waiters = [...foregroundIdleWaiters];
			foregroundIdleWaiters.clear();
			for (const resolve of waiters) resolve();
		}
	};
}

/** 串行预载共享入口；开始 I/O 前再次检查前台队列。 */
function createBackgroundRequestQueue(isBusy: () => boolean, waitUntilIdle: () => Promise<void>) {
	let tail = Promise.resolve();
	return function run<T>(work: () => Promise<T>): Promise<T> {
		const request = tail.then(async () => {
			while (isBusy()) await waitUntilIdle();
			return work();
		});
		tail = request.then(
			() => undefined,
			() => undefined,
		);
		return request;
	};
}

export const runBackgroundRequest = createBackgroundRequestQueue(hasActiveForegroundRequests, waitForForegroundIdle);

export async function apiJson<T>(
	path: string,
	options: {
		method?: "GET" | "PUT" | "POST" | "PATCH" | "DELETE";
		body?: unknown;
		signal?: AbortSignal;
		idempotencyKey?: string;
		background?: boolean;
	} = {},
): Promise<T> {
	const releaseForeground = options.background ? undefined : beginForegroundRequest();
	try {
		const method = options.method ?? "GET";
		let response: Response;
		try {
			response = await fetch(path, {
				method,
				cache: "no-store",
				credentials: "same-origin",
				signal: options.signal,
				headers:
					method === "GET"
						? undefined
						: {
								"Content-Type": "application/json",
								"X-CST-Web-Request": "1",
								"Idempotency-Key": options.idempotencyKey ?? crypto.randomUUID(),
							},
				body: method === "GET" ? undefined : JSON.stringify(options.body ?? {}),
			});
		} catch (error) {
			if (options.signal?.aborted) throw error;
			reportWebLog({
				level: "error",
				eventName: "web.api_failure",
				message: `本机接口网络异常：${method} ${path}`,
				attributes: { routePath: path },
				error: {
					errorKind: "network_error",
					errorMessage: error instanceof Error ? error.message : String(error),
				},
			});
			throw new Error("无法连接 CST Pilot 服务，请确认程序仍在运行后重试。", { cause: error });
		}
		const data: unknown = await response.json().catch(() => {
			options.signal?.throwIfAborted();
			if (response.ok && response.status !== 204 && response.status !== 205) {
				throw new ApiFailure(`请求未完成（${response.status}），请重试。`, response.status, "invalid_json");
			}
			return null;
		});
		options.signal?.throwIfAborted();
		if (!response.ok) {
			const message = (data as ApiError | null)?.error?.message;
			const code = (data as ApiError | null)?.error?.code;
			const finalMsg = typeof message === "string" ? message : `请求未完成（${response.status}），请重试。`;
			if (response.status >= 500) {
				reportWebLog({
					level: "error",
					eventName: "web.api_failure",
					message: finalMsg,
					attributes: { routePath: path, httpStatus: response.status },
					error: {
						errorKind: "http_error",
						errorCode: code,
						errorMessage: finalMsg,
					},
				});
			}
			throw new ApiFailure(finalMsg, response.status, code);
		}
		return data as T;
	} finally {
		releaseForeground?.();
	}
}

export type CatalogRefreshResult = {
	aborted: boolean;
	failedProviders: string[];
};

export function refreshModelCatalog(): Promise<CatalogRefreshResult> {
	return apiJson<CatalogRefreshResult>("/api/models/refresh", { method: "POST" });
}

export type PwshShellLaunchResult = {
	pid: number;
	activeShells: number;
	elevated: boolean;
};

/** 严格空体无查询串 POST，拉起独立内置 PowerShell 7 终端窗口。 */
export async function openPwshShell(): Promise<PwshShellLaunchResult> {
	const releaseForeground = beginForegroundRequest();
	try {
		let response: Response;
		try {
			response = await fetch("/api/pwsh/shell", {
				method: "POST",
				cache: "no-store",
				credentials: "same-origin",
				headers: {
					"X-CST-Web-Request": "1",
					"Idempotency-Key": crypto.randomUUID(),
				},
			});
		} catch (error) {
			throw new Error("无法连接 CST Pilot 服务，请确认程序仍在运行后重试。", { cause: error });
		}
		const data: unknown = await response.json().catch(() => null);
		if (!response.ok) {
			const message = (data as ApiError | null)?.error?.message;
			const code = (data as ApiError | null)?.error?.code;
			throw new ApiFailure(
				typeof message === "string" ? message : `无法打开内置 PowerShell 终端（${response.status}）。`,
				response.status,
				code,
			);
		}
		if (
			!data ||
			typeof data !== "object" ||
			!("pid" in data) ||
			typeof data.pid !== "number" ||
			!Number.isSafeInteger(data.pid) ||
			data.pid <= 0 ||
			!("activeShells" in data) ||
			typeof data.activeShells !== "number" ||
			!Number.isSafeInteger(data.activeShells) ||
			data.activeShells <= 0 ||
			!("elevated" in data) ||
			typeof data.elevated !== "boolean"
		) {
			throw new ApiFailure("无法确认内置 PowerShell 终端是否已打开。", response.status, "invalid_response");
		}
		return { pid: data.pid, activeShells: data.activeShells, elevated: data.elevated };
	} finally {
		releaseForeground();
	}
}
export type ApiKeyStartBody = {
	key?: string;
	baseUrl?: string;
	accountId?: string;
	gatewayId?: string;
};

export function startOauthLogin(
	providerId: string,
	method: "oauth" | "api_key" = "oauth",
	body: ApiKeyStartBody = {},
): Promise<OauthStatus & { started: boolean }> {
	return apiJson<OauthStatus & { started: boolean }>(
		`/api/auth/${encodeURIComponent(providerId)}/${method === "oauth" ? "oauth" : "api-key"}/start`,
		{
			method: "POST",
			body,
		},
	);
}

export function patchProviderEndpoint(
	providerId: string,
	baseUrl: string | null,
): Promise<{ providerId: string; configuredBaseUrl: string | null }> {
	return apiJson<{ providerId: string; configuredBaseUrl: string | null }>(
		`/api/auth/${encodeURIComponent(providerId)}/endpoint`,
		{
			method: "PATCH",
			body: { baseUrl },
		},
	);
}

export function getOauthStatus(providerId: string, method: "oauth" | "api_key" = "oauth"): Promise<OauthStatus> {
	return apiJson<OauthStatus>(
		`/api/auth/${encodeURIComponent(providerId)}/${method === "oauth" ? "oauth" : "api-key"}/status`,
	);
}

export function cancelOauthLogin(
	providerId: string,
	flowId?: string,
	method: "oauth" | "api_key" = "oauth",
): Promise<{ cancelled: boolean }> {
	if (!flowId) return Promise.resolve({ cancelled: false });
	return apiJson<{ cancelled: boolean }>(
		`/api/auth/${encodeURIComponent(providerId)}/${method === "oauth" ? "oauth" : "api-key"}/cancel`,
		{
			method: "POST",
			body: { flowId },
		},
	);
}

export function respondOauthLogin(
	providerId: string,
	flowId: string,
	promptId: string,
	value: string,
	method: "oauth" | "api_key" = "oauth",
) {
	return apiJson<{ accepted: boolean }>(
		`/api/auth/${encodeURIComponent(providerId)}/${method === "oauth" ? "oauth" : "api-key"}/respond`,
		{
			method: "POST",
			body: { flowId, promptId, value },
		},
	);
}
