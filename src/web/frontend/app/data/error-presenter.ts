export type AutoRetryState = {
	attempt: number;
	maxAttempts: number;
	delayMs: number;
	errorMessage: string;
	provider?: string | null;
	scheduledAt: number;
	inFlight: boolean;
};

const PROVIDER_DISPLAY_NAMES: Record<string, string> = {
	cstoa: "CSTOA",
	deepseek: "DeepSeek",
	openai: "OpenAI",
	"openai-codex": "OpenAI Codex",
	anthropic: "Anthropic",
	google: "Google",
	"google-vertex": "Google Vertex",
	openrouter: "OpenRouter",
	"github-copilot": "GitHub Copilot",
	xai: "xAI",
	groq: "Groq",
	together: "Together",
	fireworks: "Fireworks",
	cerebras: "Cerebras",
	huggingface: "Hugging Face",
	moonshotai: "Moonshot",
	"moonshotai-cn": "Moonshot",
	"kimi-coding": "Kimi",
	minimax: "MiniMax",
	"minimax-cn": "MiniMax",
	zai: "智谱 AI",
	"zai-coding-cn": "智谱 AI",
	"qwen-token-plan": "通义千问",
	"qwen-token-plan-cn": "通义千问",
	"qwen-token-plan-individual": "通义千问",
	"qwen-token-plan-individual-cn": "通义千问",
	xiaomi: "小米",
	"xiaomi-token-plan-cn": "小米",
	"xiaomi-token-plan-ams": "小米",
	"xiaomi-token-plan-sgp": "小米",
	nvidia: "NVIDIA",
	meta: "Meta",
	"cloudflare-ai-gateway": "Cloudflare",
	"cloudflare-workers-ai": "Cloudflare",
	"vercel-ai-gateway": "Vercel AI Gateway",
	opencode: "OpenCode",
	"opencode-go": "OpenCode",
	baseten: "Baseten",
	"ant-ling": "百灵",
};

export function formatProviderDisplayName(provider?: string | null): string {
	const raw = provider?.trim();
	if (!raw) return "提供商";
	return PROVIDER_DISPLAY_NAMES[raw.toLowerCase()] ?? raw;
}

const SENSITIVE_CRED_KEYS =
	"app[_-]?token|access[_-]?token|api[_-]?key|x-api-key|cst-web-session|ticket|token|secret|password";
const SENSITIVE_CRED_RE = new RegExp(
	`(?:${SENSITIVE_CRED_KEYS})["']?\\s*[:=]|\\bAuthorization\\s*:\\s*(?:Bearer|Basic|Digest|OAuth|Token|ApiKey)\\b|\\bBearer\\s+|://[^/\\s?#]+@|\\beyJ[A-Za-z0-9_-]{8,}\\.eyJ[A-Za-z0-9_-]{8,}\\.[A-Za-z0-9_-]{8,}`,
	"i",
);

export function sanitizeErrorDetail(message: string): string {
	return message
		.replace(
			/(\bAuthorization\s*:\s*(?:Digest|OAuth)\s+)(?!\[已隐藏\])(?:[A-Za-z0-9_.-]+\s*=\s*(?:"(?:\\[^\r\n]|[^"\\\r\n])*\\?(?:"|(?=\r|\n|$))|'(?:\\[^\r\n]|[^'\\\r\n])*\\?(?:'|(?=\r|\n|$))|[^\s,"';}\]]+)(?:\s*[,;]\s*)?)+/gi,
			"$1[已隐藏]",
		)
		.replace(/(\bAuthorization\s*:\s*(?:Bearer|Basic|Token|ApiKey)\s+)(?!\[已隐藏\])[^\s"',}&;)\]]+/gi, "$1[已隐藏]")
		.replace(/(\bBearer\s+)(?!\[已隐藏\])[^\s"',}&;)\]]+/gi, "$1[已隐藏]")
		.replace(/(https?:\/\/)(?!\[已隐藏\]@)([^\s/?#"'<>`\]}]+)@/gi, "$1[已隐藏]@")
		.replace(/\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b/g, "[已隐藏]")
		.replace(
			/([?&](?:ticket|app[_-]?token|access[_-]?token|api[_-]?key|token|secret|password)=)(?!\[已隐藏\])[^&#\s"',)}\]]+/gi,
			"$1[已隐藏]",
		)
		.replace(
			/((?:app[_-]?token|access[_-]?token|api[_-]?key|x-api-key|cst-web-session|ticket|token|secret|password)["']?\s*[:=]\s*")(?:\[已隐藏\]|(?:\\[^\r\n]|[^"\\\r\n])*\\?)(")?/gi,
			(_match, prefix: string, closingQuote?: string) => `${prefix}[已隐藏]${closingQuote ?? ""}`,
		)
		.replace(
			/((?:app[_-]?token|access[_-]?token|api[_-]?key|x-api-key|cst-web-session|ticket|token|secret|password)["']?\s*[:=]\s*')(?:\[已隐藏\]|(?:\\[^\r\n]|[^'\\\r\n])*\\?)(')?/gi,
			(_match, prefix: string, closingQuote?: string) => `${prefix}[已隐藏]${closingQuote ?? ""}`,
		)
		.replace(
			/((?:app[_-]?token|access[_-]?token|api[_-]?key|x-api-key|cst-web-session|ticket|token|secret|password)["']?\s*[:=]\s*)(?!["']|\[已隐藏\])[^\s"',&;)}\]]+/gi,
			"$1[已隐藏]",
		)
		.slice(0, 4000);
}

export function formatAutoRetryBadge(retry: AutoRetryState): string {
	return retry.maxAttempts > 0 ? `自动重试 ${retry.attempt}/${retry.maxAttempts}` : `自动重试第 ${retry.attempt} 次`;
}

function formatAutoRetryClause(retry: AutoRetryState, nowMs = Date.now()): string {
	const attemptTag = retry.maxAttempts > 0 ? `第 ${retry.attempt}/${retry.maxAttempts} 次` : `第 ${retry.attempt} 次`;
	if (!retry.inFlight) {
		const remainingMs = retry.scheduledAt + retry.delayMs - nowMs;
		if (remainingMs > 0) {
			const secs = Math.max(1, Math.ceil(remainingMs / 1000));
			return `将在 ${secs}s 后自动重试（${attemptTag}）`;
		}
	}
	return `正在自动重试（${attemptTag}）`;
}

function formatAutoRetryDescription(retry: AutoRetryState, nowMs = Date.now()): string {
	return `${formatAutoRetryClause(retry, nowMs)}。`;
}

const AUTH_ERROR_RE =
	/\b(?:401|403)\b|unauthorized|invalid[ _.-]?api[ _.-]?key|incorrect[ _.-]?api[ _.-]?key|authentication[_ .-]?(?:failed|error)|invalid[ _.-]?token|forbidden|凭据.*(?:无效|失效|过期)|密钥.*(?:无效|失效|过期)|登录已失效/i;
const QUOTA_ERROR_RE =
	/\b402\b|payment[ _.-]?required|insufficient[ _.-]?(?:balance|credit|credits|funds|quota)|out of credits|billing|余额不足|积分不足|额度不足|欠费/i;
const RATE_LIMIT_RE =
	/\b429\b|rate[ _.-]?limit|too many requests|resource[ _.-]?exhausted|resourceexhausted|请求过于频繁|请求频率超限|触发限流|并发超限/i;
const MODEL_NOT_FOUND_RE =
	/\b404\b|model[ _.-]?not[ _.-]?found|does not exist|no such model|unknown model|unsupported model|model.*(?:unavailable|deprecated|disabled)|模型不存在|模型不可用|未找到(?:该)?模型/i;
const CONTEXT_LENGTH_RE =
	/\b413\b|context[ _.-]?(?:length|window|limit)|maximum context|max[ _.-]?tokens|prompt is too long|input is too long|too many tokens|token limit|request too large|上下文(?:过长|超长|超出)|超出.*(?:上下文|长度上限)/i;
const SAFETY_ERROR_RE =
	/content[ _.-]?(?:filter|policy|moderation|blocked)|safety[ _.-]?(?:filter|block|policy|settings)|harm[ _.-]?category|policy[ _.-]?violation|blocked by safety|敏感内容|内容审核|安全策略|合规拦截|拒绝生成/i;
const TIMEOUT_ERROR_RE =
	/\b408\b|\b504\b|timeout|timed[ _.-]?out|deadline[ _.-]?exceeded|etimedout|请求超时|连接超时|响应超时/i;
const NETWORK_ERROR_RE =
	/econnrefused|econnreset|enotfound|ehostunreach|enetunreach|err_proxy|proxy|dns|socket hang up|tls|ssl|连接.*断开|事件流.*断开|无法连接|网络异常|代理异常|Failed to fetch|network|fetch failed/i;
const SERVER_5XX_RE =
	/\b50[023]\b|\b52[0-6]\b|internal[ _.-]?server[ _.-]?error|bad[ _.-]?gateway|service[ _.-]?unavailable|overloaded|upstream[ _.-]?(?:timeout|unavailable|gateway|5\d\d)|服务端异常|网关异常|服务暂不可用/i;

function isCleanChineseHeadline(raw: string): boolean {
	const trimmed = raw.trim();
	if (trimmed.length < 6 || trimmed.length > 200 || trimmed.includes("\n")) return false;
	const cjkCount = trimmed.match(/[\u4e00-\u9fff]/g)?.length ?? 0;
	if (cjkCount < 4) return false;
	if (SENSITIVE_CRED_RE.test(trimmed) || sanitizeErrorDetail(trimmed) !== trimmed) return false;
	if (
		/[{}[\]]|https?:\/\/|Bearer\s|ticket=|app[_-]?token|api[_-]?key|ENOSPC|ECONN|ETIMEDOUT|\b(?:4\d\d|5\d\d)\b|^[a-z0-9_.-]+:\s/i.test(
			trimmed,
		)
	) {
		return false;
	}
	return true;
}

function normalizeChineseSentence(raw: string): string {
	const cleaned = raw.trim().replaceAll("！", "。").replace(/。+$/, "");
	return `${cleaned}。`;
}

function presentModelError(
	message: string,
	provider: string | null | undefined,
	autoRetry: AutoRetryState | null,
	nowMs: number,
	detail: string,
) {
	const effectiveRaw = message.trim() || autoRetry?.errorMessage.trim() || "";
	const effectiveDetail = detail || sanitizeErrorDetail(effectiveRaw);
	const service = formatProviderDisplayName(provider ?? autoRetry?.provider);
	const retryClause = autoRetry ? formatAutoRetryClause(autoRetry, nowMs) : null;
	const compose = (symptom: string, settledGuide: string) =>
		retryClause ? `${service} ${symptom}，${retryClause}。` : `${service} ${symptom}，${settledGuide}。`;

	if (AUTH_ERROR_RE.test(effectiveRaw)) {
		return {
			kind: "auth",
			title: compose("凭据无效或已过期", "请在「设置 · 提供商」更新后重试"),
			description: "",
			action: "重新登录",
			detail: effectiveDetail,
		};
	}
	if (QUOTA_ERROR_RE.test(effectiveRaw)) {
		const isCstoa = service === "CSTOA";
		return {
			kind: "quota",
			title: compose(
				isCstoa ? "积分不足" : "账户余额不足",
				isCstoa ? "请补充积分或切换其他模型后重试" : "请充值或切换其他模型后重试",
			),
			description: "",
			action: "模型设置",
			detail: effectiveDetail,
		};
	}
	if (RATE_LIMIT_RE.test(effectiveRaw)) {
		return {
			kind: "rate",
			title: compose("请求过于频繁", "请稍后重试或切换其他模型"),
			description: "",
			action: "模型设置",
			detail: effectiveDetail,
		};
	}
	if (MODEL_NOT_FOUND_RE.test(effectiveRaw)) {
		return {
			kind: "model",
			title: compose("所选模型不存在或暂不可用", "请切换其他模型后重试"),
			description: "",
			action: "模型设置",
			detail: effectiveDetail,
		};
	}
	if (CONTEXT_LENGTH_RE.test(effectiveRaw)) {
		return {
			kind: "context",
			title: compose("当前对话超出上下文长度上限", "请压缩上下文或新建对话后重试"),
			description: "",
			action: "",
			detail: effectiveDetail,
		};
	}
	if (SAFETY_ERROR_RE.test(effectiveRaw)) {
		return {
			kind: "safety",
			title: compose("触发内容安全审核限制", "请调整提问内容后重试"),
			description: "",
			action: "",
			detail: effectiveDetail,
		};
	}
	if (TIMEOUT_ERROR_RE.test(effectiveRaw)) {
		return {
			kind: "connection",
			title: compose("请求超时", "请检查网络连接或代理配置后重新发送"),
			description: "",
			action: "",
			detail: effectiveDetail,
		};
	}
	if (NETWORK_ERROR_RE.test(effectiveRaw)) {
		return {
			kind: "connection",
			title: compose("网络连接异常", "请检查网络或代理设置后重新发送"),
			description: "",
			action: "",
			detail: effectiveDetail,
		};
	}
	if (SERVER_5XX_RE.test(effectiveRaw)) {
		return {
			kind: "server",
			title: compose("服务端或网关响应异常", "请稍后重新发送"),
			description: "",
			action: "",
			detail: effectiveDetail,
		};
	}
	if (isCleanChineseHeadline(effectiveRaw)) {
		const sentence = normalizeChineseSentence(effectiveRaw);
		return {
			kind: "general",
			title: retryClause ? `${sentence.slice(0, -1)}，${retryClause}。` : sentence,
			description: "",
			action: "模型设置",
			detail: effectiveDetail,
		};
	}
	return {
		kind: "general",
		title: compose("服务响应异常", "请检查网络后重新发送"),
		description: "",
		action: "模型设置",
		detail: effectiveDetail,
	};
}

export function presentError(
	message: string,
	{
		model = false,
		input = false,
		provider = null,
		autoRetry = null,
		nowMs = Date.now(),
	}: {
		model?: boolean;
		input?: boolean;
		provider?: string | null;
		autoRetry?: AutoRetryState | null;
		nowMs?: number;
	} = {},
) {
	const detail = sanitizeErrorDetail(message);
	if (model) {
		return presentModelError(message, provider, autoRetry, nowMs, detail);
	}
	const retryDescription = autoRetry ? formatAutoRetryDescription(autoRetry, nowMs) : null;
	if (/already_compacted|会话已压缩/.test(message))
		return {
			kind: "compaction",
			title: "会话已压缩",
			description: "上次压缩后没有新增对话，本次无需重复生成摘要。继续对话后可再次压缩。",
			action: "",
			detail,
		};
	if (/nothing_to_compact|当前没有可压缩的较早内容/.test(message))
		return {
			kind: "compaction",
			title: "暂无可压缩内容",
			description:
				"压缩会把较早的对话整理成摘要，并保留近期原文。当前内容不足以分出可总结的历史部分，请继续对话后再试。",
			action: "",
			detail,
		};
	if (/当前会话无需压缩/.test(message))
		return {
			kind: "compaction",
			title: "暂时无法压缩",
			description: "本次未找到可压缩的历史内容。可能是内容较少，或已压缩后没有新增对话；继续对话后可再次尝试。",
			action: "",
			detail,
		};
	if (/会话正在执行/.test(message))
		return { kind: "busy", title: "会话正在执行", description: "请等待当前操作完成后重试。", action: "", detail };
	if (/session_owned|该会话正由另一端使用/.test(message))
		return {
			kind: "owner",
			title: "会话正由另一端使用",
			description: "请先关闭持有此会话的 TUI 或 Web 服务，再重新打开。",
			action: "重试",
			detail,
		};
	if (/configuration_unavailable|(?:设置文件|模型或凭据配置|Web外观配置)无法读取/.test(message)) {
		const files = [...new Set(message.match(/(?:web-settings|settings|models|auth)\.json/g) ?? [])];
		return {
			kind: "configuration",
			title: "配置文件需要修正",
			description: `请检查${files.length ? ` ${files.join("、")} ` : "工具包配置文件"}，修正后重试。`,
			action: "重试",
			detail,
		};
	}
	if (AUTH_ERROR_RE.test(message))
		return {
			kind: "auth",
			title: "登录已失效",
			description: "",
			action: "重新登录",
			detail,
		};
	if (/无法写入|空间不足|未能保存|ENOSPC|EACCES|EROFS|EPERM|storage_(full|unavailable)/i.test(message))
		return {
			kind: "storage",
			title: "保存失败",
			description: input ? "输入已保留，请检查空间或权限。" : "请检查空间或权限。",
			action: "重试",
			detail,
		};
	if (/连接.*断开|事件流.*断开|无法连接|Failed to fetch|network|fetch failed/i.test(message))
		return {
			kind: "connection",
			title: input ? "提交待确认" : "连接断开",
			description: input ? "输入已保留，恢复后重试核查提交。" : "正在重连，输入已保留。",
			action: "重新连接",
			detail,
		};
	if (/export_too_tall|超过\s*100,?000|文档高度超出/i.test(message))
		return {
			kind: "general",
			title: "导出内容过长",
			description: "请缩短当前分支对话，或改用 HTML 格式导出。",
			action: "",
			detail,
		};
	if (/export_too_large|超过\s*32\s*MiB|快照超出上限/i.test(message))
		return {
			kind: "general",
			title: "导出体积超出上限",
			description: "请取消勾选过程结果或缩短当前分支后再试。",
			action: "",
			detail,
		};
	if (/图片总大小不能超过|仅支持.*图片|图片不完整|无法添加图片|无法恢复未发送的图片/.test(message))
		return {
			kind: "general",
			title: message,
			description: "已保留当前文字草稿与前序合法图片。",
			action: "",
			detail,
		};
	if (
		/^`\/shell`\s*不接受参数|无法确认内置(?:\s*Pwsh\s*7|Pwsh7| PowerShell) 终端是否已打开|内置(?:\s*Pwsh\s*7|Pwsh7| PowerShell) 终端.*上限/.test(
			message,
		)
	)
		return {
			kind: "general",
			title: message,
			description: input ? "已保留当前输入草稿。" : "",
			action: "",
			detail,
		};
	if (RATE_LIMIT_RE.test(message))
		return {
			kind: "rate",
			title: "请求过于频繁",
			description: retryDescription ?? "请稍后重试或切换其他模型。",
			action: "模型设置",
			detail,
		};
	if (input && isCleanChineseHeadline(message))
		return {
			kind: "general",
			title: message.trim(),
			description: "",
			action: "",
			detail,
		};
	return {
		kind: "general",
		title: "操作未完成",
		description: retryDescription ?? "请检查设置后重试。",
		action: "模型设置",
		detail,
	};
}
