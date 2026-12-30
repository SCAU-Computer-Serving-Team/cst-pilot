import { Input, Label, ListBox, Select, TextField } from "@heroui/react";
import {
	ArrowRight,
	Check,
	ChevronDown,
	Eye,
	EyeOff,
	KeyRound,
	QrCode,
	ShieldCheck,
	SlidersHorizontal,
} from "lucide-react";
import {
	type FormEvent,
	type MutableRefObject,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { useNavigate, useSearchParams } from "react-router";
import { type ApiKeyStartBody, apiJson, type ProviderEndpointMode, type ProviderStatus } from "../data/api";
import { DEFAULT_CONTEXT_WINDOW } from "../settings/custom-model-defaults";
import { IconSwap } from "../shell/icon-swap";
import { usePanelDismiss } from "../shell/panel-dismiss";
import { OAuthPanel } from "./oauth-panel";
import { ProviderPicker } from "./provider-picker";
import {
	CSTOA_PROVIDER,
	chooseLoginTab,
	initialLogin,
	type LoginTab,
	loginSuccessPath,
	loginTabs,
	orderedProviders,
	returnPath,
	tabProviders,
} from "./providers";

type LoginStep = "choice" | "cstoa" | "cstoa_key" | "api_key" | "oauth" | "custom_gateway";
const CUSTOM_PROTOCOLS = [
	["openai-completions", "OpenAI Chat Completions"],
	["openai-responses", "OpenAI Responses"],
	["anthropic-messages", "Anthropic Messages"],
	["google-generative-ai", "Google Gemini"],
] as const;
const trimSlash = (url: string) => url.trim().replace(/\/+$/, "");

function inferEndpointMode(item: ProviderStatus | undefined): ProviderEndpointMode {
	if (!item) return "single";
	if (item.endpointMode) return item.endpointMode;
	if (item.custom) return "custom";
	if (
		item.id === "cstoa" ||
		item.id === "openai-codex" ||
		item.id === "github-copilot" ||
		item.id === "google-gemini-cli" ||
		item.id === "google-antigravity"
	) {
		return "managed_oauth";
	}
	if (item.id === "cloudflare-workers-ai" || item.id === "cloudflare-ai-gateway") return "cloudflare_template";
	if (item.id === "opencode-go" || item.id === "opencode" || item.id === "openrouter" || item.id === "fireworks") {
		return "multi_endpoint";
	}
	return "single";
}

function inferInitialStep(requestedProvider: string | null, requestedMethod: string | null): LoginStep {
	if (!requestedProvider && !requestedMethod) return "choice";
	if (requestedProvider === CSTOA_PROVIDER) {
		return requestedMethod === "api_key" ? "cstoa_key" : "cstoa";
	}
	if (requestedMethod === "oauth") return "oauth";
	if (requestedMethod === "api_key") return "api_key";
	return requestedProvider ? "api_key" : "choice";
}

export function ProviderLoginForm({
	standalone = false,
	backHandlerRef,
}: {
	standalone?: boolean;
	backHandlerRef?: MutableRefObject<(() => boolean) | null>;
}) {
	const navigate = useNavigate();
	const [params] = useSearchParams();
	const [providers, setProviders] = useState<ProviderStatus[]>([]);
	const [oauthProviders, setOauthProviders] = useState<ProviderStatus[]>([]);
	const requestedProvider = params.get("provider");
	const requestedMethod = params.get("method");
	const hasDirectRequest = Boolean(requestedProvider || requestedMethod);
	const [step, setStep] = useState<LoginStep>(() =>
		standalone ? "cstoa" : inferInitialStep(requestedProvider, requestedMethod),
	);
	const stepRef = useRef<LoginStep>(step);
	stepRef.current = step;
	const [cameFromChoice, setCameFromChoice] = useState(!standalone && !hasDirectRequest);
	const [mode, setMode] = useState<LoginTab>("cstoa");
	const [provider, setProvider] = useState("");
	const [oauthProvider, setOauthProvider] = useState("");
	const [baseUrl, setBaseUrl] = useState("");
	const [accountId, setAccountId] = useState("");
	const [gatewayId, setGatewayId] = useState("");
	const [apiKey, setApiKey] = useState("");
	const [showKey, setShowKey] = useState(false);
	const [customServiceId, setCustomServiceId] = useState("");
	const [customApi, setCustomApi] = useState("openai-completions");
	const [customProtoOpen, setCustomProtoOpen] = useState(false);
	const [customBaseUrl, setCustomBaseUrl] = useState("");
	const [customModelId, setCustomModelId] = useState("");
	const [customApiKey, setCustomApiKey] = useState("");
	const [customShowKey, setCustomShowKey] = useState(false);
	const [customSaving, setCustomSaving] = useState(false);
	const customProtoTriggerRef = useRef<HTMLButtonElement>(null);
	usePanelDismiss(customProtoOpen, () => setCustomProtoOpen(false), undefined, customProtoTriggerRef);
	const [loading, setLoading] = useState(true);
	const [loadFailed, setLoadFailed] = useState(false);
	const [reloadNonce, setReloadNonce] = useState(0);
	const [apiFlow, setApiFlow] = useState<{ id: string; body: ApiKeyStartBody } | null>(null);
	const [error, setError] = useState("");
	const stackRef = useRef<HTMLDivElement>(null);
	const switchRef = useRef<HTMLElement>(null);
	const switchTabRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
	const [switchPill, setSwitchPill] = useState<{ left: number; width: number; instant: boolean } | null>(null);
	const switchMode = useRef(mode);
	const prevStepRef = useRef<LoginStep>(step);
	const destination = returnPath(params.get("returnTo") ?? (standalone ? "/settings#accounts" : null));
	const exited = useRef(false);
	const measureSwitch = useCallback((instant: boolean) => {
		const btn = switchTabRefs.current.get(switchMode.current);
		if (!btn || btn.offsetWidth <= 0) return;
		const left = btn.offsetLeft;
		const width = btn.offsetWidth;
		setSwitchPill((prev) => (prev?.left === left && prev.width === width ? prev : { left, width, instant }));
	}, []);
	useLayoutEffect(() => {
		switchMode.current = mode;
		if (standalone) measureSwitch(false);
	}, [standalone, mode, measureSwitch]);
	useEffect(() => {
		const group = switchRef.current;
		if (!group || typeof ResizeObserver !== "function") return;
		const observer = new ResizeObserver(() => measureSwitch(true));
		observer.observe(group);
		return () => observer.disconnect();
	}, [measureSwitch]);
	useEffect(() => {
		exited.current = false;
		return () => {
			exited.current = true;
		};
	}, []);
	useEffect(() => {
		if (prevStepRef.current === step) return;
		prevStepRef.current = step;
		const frame = requestAnimationFrame(() => {
			const container = stackRef.current;
			if (!container) return;
			const target =
				container.querySelector<HTMLElement>("input:not([disabled]), button:not([disabled])") ?? container;
			target.focus({ preventScroll: true });
		});
		return () => cancelAnimationFrame(frame);
	}, [step]);
	const close = useCallback(() => {
		exited.current = true;
		setApiKey("");
		void navigate(destination);
	}, [navigate, destination]);
	const handleStepBack = useCallback(() => {
		if (apiFlow) {
			setApiFlow(null);
			setError("");
			return true;
		}
		if (!standalone && cameFromChoice && step !== "choice") {
			setStep("choice");
			setApiKey("");
			setBaseUrl("");
			setAccountId("");
			setGatewayId("");
			setShowKey(false);
			setCustomProtoOpen(false);
			setCustomShowKey(false);
			setError("");
			return true;
		}
		return false;
	}, [standalone, cameFromChoice, step, apiFlow]);
	useEffect(() => {
		if (!backHandlerRef) return;
		backHandlerRef.current = handleStepBack;
		return () => {
			backHandlerRef.current = null;
		};
	}, [backHandlerRef, handleStepBack]);
	useEffect(() => {
		const onEscape = (event: KeyboardEvent) => {
			if (
				event.key !== "Escape" ||
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229 ||
				document.querySelector(".login-provider-popover")
			)
				return;
			event.preventDefault();
			if (!handleStepBack()) close();
		};
		document.addEventListener("keydown", onEscape);
		return () => document.removeEventListener("keydown", onEscape);
	}, [close, handleStepBack]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: reloadNonce 显式用于失败后手动重新拉取服务列表
	useEffect(() => {
		const controller = new AbortController();
		setLoading(true);
		setLoadFailed(false);
		setError("");
		setApiFlow(null);
		apiJson<{ providers: ProviderStatus[] }>("/api/auth", { signal: controller.signal })
			.then((data) => {
				const all = orderedProviders(data.providers);
				const keys = all.filter((item) => !item.custom && item.supportsApiKey);
				const oauth = all.filter((item) => item.supportsOAuth);
				setProviders(all);
				setOauthProviders(oauth);
				if (requestedProvider && !all.some((item) => item.id === requestedProvider)) {
					setError("请求的提供商不存在，请重新选择。");
					setMode("api_key");
					setStep("api_key");
					setCameFromChoice(false);
					const fallback = keys[0];
					setProvider(fallback?.id ?? "");
					setBaseUrl(fallback?.configuredBaseUrl ?? fallback?.defaultBaseUrl ?? "");
					setAccountId(fallback?.cloudflareAccountId ?? "");
					setGatewayId(fallback?.cloudflareGatewayId ?? "");
					setOauthProvider("");
					return;
				}
				const initial = initialLogin(all, requestedProvider, requestedMethod);
				const nextMode: LoginTab =
					initial?.method === "oauth" && initial.providerId === CSTOA_PROVIDER
						? "cstoa"
						: (initial?.method ?? "api_key");
				const chosen = all.find((item) => item.id === initial?.providerId);
				setMode(nextMode);
				setProvider(initial?.providerId ?? "");
				setOauthProvider(initial?.providerId ?? "");
				setBaseUrl(chosen?.configuredBaseUrl ?? chosen?.defaultBaseUrl ?? "");
				setAccountId(chosen?.cloudflareAccountId ?? "");
				setGatewayId(chosen?.cloudflareGatewayId ?? "");
				if (!standalone) {
					if (!hasDirectRequest) {
						setStep("choice");
						setCameFromChoice(true);
					} else {
						setCameFromChoice(false);
						if (initial?.providerId === CSTOA_PROVIDER && initial.method === "api_key") setStep("cstoa_key");
						else if (nextMode === "cstoa") setStep("cstoa");
						else if (nextMode === "oauth") setStep("oauth");
						else setStep("api_key");
					}
				}
				setError(
					all.some((item) => typeof item.supportsOAuth !== "boolean")
						? "当前服务端未更新登录能力，请重启 CST Pilot 后重试。"
						: "",
				);
			})
			.catch((cause: unknown) => {
				if (!controller.signal.aborted) {
					setLoadFailed(true);
					setError(cause instanceof Error ? cause.message : "无法读取提供商，请重试。");
				}
			})
			.finally(() => {
				if (!controller.signal.aborted) setLoading(false);
			});
		return () => controller.abort();
	}, [requestedProvider, requestedMethod, standalone, hasDirectRequest, reloadNonce]);
	const selectedOAuth = oauthProviders.find((item) => item.id === oauthProvider);
	const selected = providers.find((item) => item.id === (mode !== "api_key" ? oauthProvider : provider));
	const selectedMode = inferEndpointMode(selected);
	const selectedDefaultUrl = selected?.defaultBaseUrl ?? "";
	const selectedUrlDiffers =
		Boolean(selected?.configuredBaseUrl) ||
		(selectedDefaultUrl !== "" && trimSlash(baseUrl) !== trimSlash(selectedDefaultUrl));
	const cstoaProvider = providers.find((item) => item.id === CSTOA_PROVIDER);
	const hasCstoaOAuth = !!cstoaProvider?.supportsOAuth;
	const hasCstoaApiKey = !!cstoaProvider?.supportsApiKey;
	const hasOtherOAuth = tabProviders(providers, "oauth").length > 0;
	const hasApiKey = tabProviders(providers, "api_key").length > 0;

	function syncFieldsForProvider(target: ProviderStatus | undefined) {
		setBaseUrl(target?.configuredBaseUrl ?? target?.defaultBaseUrl ?? "");
		setAccountId(target?.cloudflareAccountId ?? "");
		setGatewayId(target?.cloudflareGatewayId ?? "");
	}

	function submit(event: FormEvent<HTMLFormElement>) {
		event.preventDefault();
		if (loading || !provider) return;
		if (step === "cstoa_key" && !apiKey.trim()) return;
		const body: ApiKeyStartBody = { ...(apiKey.trim() ? { key: apiKey } : {}) };
		if (step !== "cstoa_key") {
			if (selectedMode === "cloudflare_template") {
				if (accountId.trim()) body.accountId = accountId.trim();
				if (provider === "cloudflare-ai-gateway" && gatewayId.trim()) {
					body.gatewayId = gatewayId.trim();
				}
			} else if (selectedMode === "single") {
				const trimmed = baseUrl.trim();
				if (trimmed && trimSlash(trimmed) !== trimSlash(selectedDefaultUrl)) {
					body.baseUrl = trimmed;
				} else if (selected?.configuredBaseUrl && selectedDefaultUrl) {
					body.baseUrl = selectedDefaultUrl;
				}
			}
		}
		setError("");
		setApiFlow({ id: crypto.randomUUID(), body });
		setApiKey("");
	}

	async function submitCustomGateway(event: FormEvent<HTMLFormElement>) {
		event.preventDefault();
		if (customSaving) return;
		const serviceId = customServiceId.trim();
		const url = customBaseUrl.trim();
		const modelId = customModelId.trim();
		const key = customApiKey.trim();
		if (!serviceId || !url || !modelId) {
			setError("请完整填写服务 ID、Base URL 与默认模型 ID。");
			return;
		}
		if (!/^[a-z][a-z0-9_-]{1,63}$/.test(serviceId)) {
			setError("服务 ID 需以小写字母开头，仅含小写字母、数字、连字符或下划线。");
			return;
		}
		setCustomSaving(true);
		setError("");
		try {
			await apiJson("/api/auth/custom", {
				method: "POST",
				body: {
					id: serviceId,
					name: serviceId,
					baseUrl: url,
					api: customApi,
					models: [
						{
							id: modelId,
							name: modelId,
							contextWindow: DEFAULT_CONTEXT_WINDOW,
							maxTokens: 16_384,
							reasoning: false,
							image: false,
						},
					],
					...(key ? { apiKey: key } : {}),
				},
			});
			if (!exited.current && stepRef.current === "custom_gateway") {
				setCustomServiceId("");
				setCustomBaseUrl("");
				setCustomModelId("");
				setCustomApiKey("");
				setCustomShowKey(false);
				void navigate(destination);
			}
		} catch (cause) {
			if (!exited.current && stepRef.current === "custom_gateway") {
				setError(cause instanceof Error ? cause.message : "无法保存自定义网关，请检查填写内容。");
			}
		} finally {
			if (!exited.current) setCustomSaving(false);
		}
	}

	function enterStep(target: LoginStep) {
		setApiFlow(null);
		setApiKey("");
		setShowKey(false);
		setError("");
		if (target === "cstoa") {
			setMode("cstoa");
			setProvider(CSTOA_PROVIDER);
			setOauthProvider(CSTOA_PROVIDER);
			syncFieldsForProvider(cstoaProvider);
		} else if (target === "cstoa_key") {
			setMode("api_key");
			setProvider(CSTOA_PROVIDER);
			setOauthProvider(CSTOA_PROVIDER);
			syncFieldsForProvider(cstoaProvider);
		} else if (target === "oauth") {
			const choice = chooseLoginTab(providers, "oauth", selected?.id ?? "");
			setMode("oauth");
			if (choice) {
				setProvider(choice.id);
				setOauthProvider(choice.id);
				syncFieldsForProvider(choice);
			}
		} else if (target === "api_key") {
			const candidates = tabProviders(providers, "api_key");
			const preferred = candidates.find((item) => item.id !== CSTOA_PROVIDER) ?? candidates[0];
			setMode("api_key");
			if (preferred) {
				setProvider(preferred.id);
				setOauthProvider(preferred.id);
				syncFieldsForProvider(preferred);
			}
		}
		setStep(target);
	}

	function chooseMode(tab: LoginTab) {
		const choice = chooseLoginTab(providers, tab, selected?.id ?? "");
		if (!choice) return;
		setMode(tab);
		setApiFlow(null);
		setProvider(choice.id);
		setOauthProvider(choice.id);
		setApiKey("");
		syncFieldsForProvider(choice);
		setError("");
	}
	function chooseProvider(id: string) {
		const choice = initialLogin(providers, id, mode === "cstoa" ? "oauth" : mode);
		if (!choice) return;
		const chosen = providers.find((item) => item.id === choice.providerId);
		setProvider(choice.providerId);
		setApiFlow(null);
		setOauthProvider(choice.providerId);
		setMode(choice.method === "oauth" && choice.providerId === CSTOA_PROVIDER ? "cstoa" : choice.method);
		setApiKey("");
		syncFieldsForProvider(chosen);
		setError("");
	}
	const picker = (
		<ProviderPicker
			providers={standalone ? providers.filter((item) => !item.custom) : tabProviders(providers, mode)}
			selected={selected?.id ?? ""}
			standalone={standalone}
			disabled={loading}
			onChange={chooseProvider}
		/>
	);
	const retryButton = loadFailed ? (
		<button
			type="button"
			className="tier-1-btn-outline login-action-btn"
			onClick={() => setReloadNonce((n) => n + 1)}
		>
			重试读取服务
		</button>
	) : null;

	const endpointFields =
		selectedMode === "cloudflare_template" ? (
			<>
				<TextField className="login-field" value={accountId} onChange={setAccountId}>
					<Label>Account ID</Label>
					<Input
						className="login-input"
						placeholder="Account ID"
						autoComplete="off"
						spellCheck={false}
						disabled={loading}
					/>
				</TextField>
				{provider === "cloudflare-ai-gateway" && (
					<TextField className="login-field" value={gatewayId} onChange={setGatewayId}>
						<Label>Gateway ID</Label>
						<Input
							className="login-input"
							placeholder="Gateway ID"
							autoComplete="off"
							spellCheck={false}
							disabled={loading}
						/>
					</TextField>
				)}
			</>
		) : selectedMode === "multi_endpoint" ? (
			<div className="login-field">
				<span className="provider-field-label">服务地址</span>
				<span className="settings-description">{selected?.endpointSummary ?? "官方默认"}</span>
			</div>
		) : selectedMode === "single" ? (
			<TextField className="login-field" value={baseUrl} onChange={setBaseUrl}>
				<div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
					<Label>服务地址</Label>
					{selectedUrlDiffers && selectedDefaultUrl && (
						<button
							type="button"
							className="settings-inline-action"
							onClick={() => {
								setBaseUrl(selectedDefaultUrl);
								setError("");
							}}
						>
							恢复默认
						</button>
					)}
				</div>
				<Input
					className="login-input"
					type="url"
					placeholder={selectedDefaultUrl || "https://"}
					autoComplete="url"
					spellCheck={false}
					disabled={loading}
				/>
			</TextField>
		) : null;

	if (standalone) {
		return (
			<div className="provider-config-form settings-card" data-method={mode}>
				{picker}
				<div className="provider-method-row">
					<span className="provider-field-label">登录方式</span>
					<section
						ref={switchRef}
						className="login-switch"
						data-pill-ready={switchPill ? "true" : undefined}
						aria-label="登录方式"
					>
						{switchPill && (
							<span
								className="login-switch-pill"
								aria-hidden="true"
								data-instant={switchPill.instant ? "true" : undefined}
								style={{
									transform: `translate3d(${switchPill.left}px, 0, 0)`,
									width: `${switchPill.width}px`,
								}}
							/>
						)}
						{loginTabs.map((tab) => (
							<button
								key={tab.id}
								ref={(node) => {
									if (node) switchTabRefs.current.set(tab.id, node);
									else switchTabRefs.current.delete(tab.id);
								}}
								type="button"
								className={mode === tab.id ? "login-switch-active" : "login-switch-inactive"}
								aria-pressed={mode === tab.id}
								disabled={loading || !tabProviders(providers, tab.id).length}
								onClick={() => chooseMode(tab.id)}
							>
								{tab.label}
							</button>
						))}
					</section>
				</div>
				{error ? (
					<p className="login-message login-message--error login-message--inline" role="alert">
						{error}
					</p>
				) : null}
				{mode !== "api_key" && selectedOAuth ? (
					<div className="provider-oauth-row">
						<span className="provider-field-label">授权</span>
						<OAuthPanel
							key={oauthProvider}
							providerId={oauthProvider}
							providerName={selectedOAuth.name}
							standalone
							onCancel={close}
							onSuccess={() => {
								if (!exited.current) void navigate(loginSuccessPath(oauthProvider, "oauth", destination));
							}}
						/>
					</div>
				) : apiFlow ? (
					<div className="provider-oauth-row">
						<span className="provider-field-label">凭据</span>
						<OAuthPanel
							key={apiFlow.id}
							method="api_key"
							providerId={provider}
							providerName={selected?.name ?? provider}
							initialBody={apiFlow.body}
							standalone
							onCancel={() => setApiFlow(null)}
							onSuccess={() => {
								if (!exited.current) void navigate(loginSuccessPath(provider, "api_key", destination));
							}}
						/>
					</div>
				) : (
					<form className="login-api-form" onSubmit={submit}>
						<div className="login-fields">
							{endpointFields}
							<TextField className="login-field" value={apiKey} onChange={setApiKey}>
								<Label>API KEY</Label>
								<div className="login-key-field">
									<Input
										className="login-input"
										type={showKey ? "text" : "password"}
										placeholder="输入 API KEY"
										autoComplete="off"
										spellCheck={false}
										disabled={loading}
									/>
									<button
										type="button"
										className="btn-icon xs-24 login-key-visibility"
										onClick={() => setShowKey((visible) => !visible)}
										aria-label={showKey ? "隐藏 API Key" : "显示 API Key"}
									>
										<IconSwap
											active={showKey}
											size={16}
											idle={<Eye size={16} aria-hidden="true" />}
											swapped={<EyeOff size={16} aria-hidden="true" />}
										/>
									</button>
								</div>
							</TextField>
						</div>
						<div className="provider-form-actions">
							<button type="button" className="btn-ghost provider-cancel" onClick={close}>
								取消
							</button>
							<button type="submit" disabled={loading || !provider} className="tier-1-btn-primary login-submit">
								保存
							</button>
						</div>
					</form>
				)}
			</div>
		);
	}

	/* 视图 1：tM7YQ 登录 · 选择方式（300px 栈列） */
	if (step === "choice") {
		return (
			<div key="choice" ref={stackRef} tabIndex={-1} className="login-stack login-step-enter" data-step="choice">
				<header className="login-stack-head">
					<h1>登录 CST Pilot</h1>
					<p>选择登录方式</p>
				</header>
				{error ? (
					<p className="login-message login-message--error login-message--inline" role="alert">
						{error}
					</p>
				) : null}
				{retryButton}
				<div className="login-stack-group">
					<button
						type="button"
						className="tier-1-btn-primary login-choice-primary"
						disabled={loading || (!hasCstoaOAuth && !hasCstoaApiKey)}
						onClick={() => enterStep(hasCstoaOAuth ? "cstoa" : "cstoa_key")}
					>
						{!hasCstoaOAuth && hasCstoaApiKey ? (
							<>
								<KeyRound size={14} aria-hidden="true" />
								使用 CSTOA API Key 登录
							</>
						) : (
							<>
								<QrCode size={14} aria-hidden="true" />
								使用 CSTOA 扫码登录
							</>
						)}
					</button>
					<button
						type="button"
						className="tier-1-btn-outline login-choice-btn"
						disabled={loading || !hasApiKey}
						onClick={() => enterStep("api_key")}
					>
						<KeyRound size={14} aria-hidden="true" />
						API Key 登录
					</button>
					<button
						type="button"
						className="tier-1-btn-outline login-choice-btn"
						disabled={loading || !hasOtherOAuth}
						onClick={() => enterStep("oauth")}
					>
						<ShieldCheck size={14} aria-hidden="true" />
						OAuth 登录
					</button>
				</div>
				<div className="login-divider" aria-hidden="true">
					<span />
					<small>其他连接方式</small>
					<span />
				</div>
				<div className="login-stack-group">
					<button
						type="button"
						className="tier-1-btn-outline login-choice-btn"
						disabled={loading}
						onClick={() => enterStep("custom_gateway")}
					>
						<SlidersHorizontal size={14} aria-hidden="true" />
						自定义网关
					</button>
					<button type="button" className="btn-ghost login-skip-btn" onClick={close}>
						跳过，直接进入主页
						<ArrowRight size={12} aria-hidden="true" />
					</button>
				</div>
			</div>
		);
	}

	/* 视图 2：q6DJ3u CSTOA 登录 · 手机扫码（268px 居中主体列） */
	if (step === "cstoa") {
		return (
			<div
				key="cstoa"
				ref={stackRef}
				tabIndex={-1}
				className="login-stack login-stack--qr login-step-enter"
				data-step="cstoa"
			>
				<header className="login-stack-head login-stack-head--center">
					<h1>扫码登录 CSTOA</h1>
				</header>
				{error ? (
					<p className="login-message login-message--error login-message--inline" role="alert">
						{error}
					</p>
				) : null}
				{loading ? (
					<output className="login-message login-message--inline">正在读取登录服务…</output>
				) : loadFailed ? (
					retryButton
				) : selectedOAuth ? (
					<OAuthPanel
						key={oauthProvider}
						providerId={oauthProvider}
						providerName={selectedOAuth.name}
						onCancel={close}
						onSuccess={() => {
							if (!exited.current) void navigate(loginSuccessPath(oauthProvider, "oauth", destination));
						}}
					/>
				) : (
					<output className="login-message login-message--inline">当前未启用 CSTOA 扫码登录。</output>
				)}
				{hasCstoaApiKey && (
					<div className="login-stack-group">
						<button
							type="button"
							className="tier-1-btn-outline login-action-btn"
							onClick={() => enterStep("cstoa_key")}
						>
							<KeyRound size={14} aria-hidden="true" />
							改用 CSTOA API Key
						</button>
					</div>
				)}
			</div>
		);
	}

	/* 视图 3：KpugI CSTOA 登录 · API Key（300px 密钥登录栈） */
	if (step === "cstoa_key") {
		return (
			<div
				key="cstoa_key"
				ref={stackRef}
				tabIndex={-1}
				className="login-stack login-step-enter"
				data-step="cstoa_key"
			>
				<header className="login-stack-head">
					<h1>使用 CSTOA API Key 登录</h1>
					<p>填写在 CSTOA AI Console 创建的个人密钥，登录后自动同步团队模型与可用积分。</p>
				</header>
				{error ? (
					<p className="login-message login-message--error login-message--inline" role="alert">
						{error}
					</p>
				) : null}
				{loadFailed ? (
					retryButton
				) : apiFlow ? (
					<>
						<OAuthPanel
							key={apiFlow.id}
							method="api_key"
							providerId={CSTOA_PROVIDER}
							providerName={cstoaProvider?.name ?? "CSTOA"}
							initialBody={apiFlow.body}
							onCancel={() => setApiFlow(null)}
							onSuccess={() => {
								if (!exited.current) void navigate(loginSuccessPath(CSTOA_PROVIDER, "api_key", destination));
							}}
						/>
						{hasCstoaOAuth && (
							<div className="login-stack-group">
								<button
									type="button"
									className="tier-1-btn-outline login-action-btn"
									onClick={() => enterStep("cstoa")}
								>
									<QrCode size={14} aria-hidden="true" />
									改用手机扫码登录
								</button>
							</div>
						)}
					</>
				) : (
					<form className="login-api-form" onSubmit={submit}>
						<TextField className="login-field" value={apiKey} onChange={setApiKey}>
							<Label>CSTOA 个人密钥</Label>
							<div className="login-key-field">
								<Input
									className="login-input"
									type={showKey ? "text" : "password"}
									placeholder="输入 CSTOA API Key"
									autoComplete="off"
									spellCheck={false}
									disabled={loading}
								/>
								<button
									type="button"
									className="btn-icon xs-24 login-key-visibility"
									onClick={() => setShowKey((visible) => !visible)}
									aria-label={showKey ? "隐藏 API Key" : "显示 API Key"}
								>
									{showKey ? <EyeOff size={16} aria-hidden="true" /> : <Eye size={16} aria-hidden="true" />}
								</button>
							</div>
						</TextField>
						<div className="login-stack-group">
							<button
								type="submit"
								disabled={loading || !apiKey.trim()}
								className="tier-1-btn-primary login-action-btn"
							>
								验证密钥并登录
							</button>
							{hasCstoaOAuth && (
								<button
									type="button"
									className="tier-1-btn-outline login-action-btn"
									onClick={() => enterStep("cstoa")}
								>
									<QrCode size={14} aria-hidden="true" />
									改用手机扫码登录
								</button>
							)}
						</div>
					</form>
				)}
			</div>
		);
	}

	/* 视图 4：通用 OAuth 登录（300px 表单栈） */
	if (step === "oauth") {
		return (
			<div key="oauth" ref={stackRef} tabIndex={-1} className="login-stack login-step-enter" data-step="oauth">
				<header className="login-stack-head">
					<h1>OAuth 登录</h1>
					<p>选择支持 OAuth 的提供商完成授权</p>
				</header>
				{picker}
				{error ? (
					<p className="login-message login-message--error login-message--inline" role="alert">
						{error}
					</p>
				) : null}
				{loading ? (
					<output className="login-message login-message--inline">正在读取登录服务…</output>
				) : loadFailed ? (
					retryButton
				) : selectedOAuth ? (
					<OAuthPanel
						key={oauthProvider}
						providerId={oauthProvider}
						providerName={selectedOAuth.name}
						onCancel={close}
						onSuccess={() => {
							if (!exited.current) void navigate(loginSuccessPath(oauthProvider, "oauth", destination));
						}}
					/>
				) : (
					<output className="login-message login-message--inline">暂无支持 OAuth 的提供商。</output>
				)}
			</div>
		);
	}

	/* 视图 4.5：自定义网关接入（300px 4 字段表单栈） */
	if (step === "custom_gateway") {
		return (
			<div
				key="custom_gateway"
				ref={stackRef}
				tabIndex={-1}
				className="login-stack login-step-enter"
				data-step="custom_gateway"
			>
				<header className="login-stack-head">
					<h1>接入自定义网关</h1>
					<p>连接兼容 OpenAI、Anthropic 或 Gemini 协议的提供商，保存至本地配置。</p>
				</header>
				<form className="login-api-form" onSubmit={(event) => void submitCustomGateway(event)}>
					<div className="login-form-fields">
						<div
							style={{
								display: "grid",
								gridTemplateColumns: "116px minmax(0, 1fr)",
								gap: "var(--space-inline)",
							}}
						>
							<TextField
								className="login-field"
								value={customServiceId}
								onChange={(v) => {
									setCustomServiceId(v);
									if (error) setError("");
								}}
								isDisabled={customSaving}
							>
								<Label>服务 ID</Label>
								<Input
									className="login-input"
									style={{ fontFamily: "var(--font-mono)" }}
									maxLength={64}
									placeholder="my-gateway"
									autoComplete="off"
									spellCheck={false}
								/>
							</TextField>
							<Select
								aria-label="接口协议"
								className="login-field login-provider"
								isOpen={customProtoOpen}
								onOpenChange={setCustomProtoOpen}
								selectedKey={customApi}
								isDisabled={customSaving}
								onSelectionChange={(key) => {
									if (key) setCustomApi(String(key));
									setCustomProtoOpen(false);
								}}
							>
								<Label>接口协议</Label>
								<Select.Trigger ref={customProtoTriggerRef} className="login-input">
									<Select.Value>
										{CUSTOM_PROTOCOLS.find(([id]) => id === customApi)?.[1] ?? "OpenAI Chat Completions"}
									</Select.Value>
									<ChevronDown size={14} aria-hidden="true" />
								</Select.Trigger>
								<Select.Popover
									className="tier-2-glass tier-2-menu login-provider-popover"
									placement="bottom end"
									offset={6}
								>
									<ListBox aria-label="接口协议" className="tier-2-menu-list login-provider-list">
										{CUSTOM_PROTOCOLS.map(([id, title]) => (
											<ListBox.Item
												key={id}
												id={id}
												textValue={title}
												className="menu-row login-provider-option"
											>
												<span className="login-provider-option-name">{title}</span>
												<span className="login-provider-check">
													<Check size={14} aria-hidden="true" />
												</span>
											</ListBox.Item>
										))}
									</ListBox>
								</Select.Popover>
							</Select>
						</div>
						<TextField
							className="login-field"
							value={customBaseUrl}
							onChange={(v) => {
								setCustomBaseUrl(v);
								if (error) setError("");
							}}
							isDisabled={customSaving}
						>
							<Label>Base URL</Label>
							<Input
								className="login-input"
								type="url"
								style={{ fontFamily: "var(--font-mono)" }}
								maxLength={2048}
								placeholder="https://api.example.com/v1"
								autoComplete="url"
								spellCheck={false}
							/>
						</TextField>
						<TextField
							className="login-field"
							value={customModelId}
							onChange={(v) => {
								setCustomModelId(v);
								if (error) setError("");
							}}
							isDisabled={customSaving}
						>
							<Label>默认模型 ID</Label>
							<Input
								className="login-input"
								style={{ fontFamily: "var(--font-mono)" }}
								maxLength={128}
								placeholder="gpt-4o"
								autoComplete="off"
								spellCheck={false}
							/>
						</TextField>
						<TextField
							className="login-field"
							value={customApiKey}
							onChange={(v) => {
								setCustomApiKey(v);
								if (error) setError("");
							}}
							isDisabled={customSaving}
						>
							<Label>API Key（可选）</Label>
							<div className="login-key-field">
								<Input
									className="login-input"
									type={customShowKey ? "text" : "password"}
									style={{ fontFamily: "var(--font-mono)" }}
									maxLength={8192}
									placeholder="输入 API Key"
									autoComplete="off"
									spellCheck={false}
								/>
								<button
									type="button"
									className="btn-icon xs-24 login-key-visibility"
									onClick={() => setCustomShowKey((visible) => !visible)}
									aria-label={customShowKey ? "隐藏 API Key" : "显示 API Key"}
								>
									<IconSwap
										active={customShowKey}
										size={16}
										idle={<Eye size={16} aria-hidden="true" />}
										swapped={<EyeOff size={16} aria-hidden="true" />}
									/>
								</button>
							</div>
						</TextField>
						{error ? (
							<p className="login-message login-message--error login-message--inline" role="alert">
								{error}
							</p>
						) : null}
					</div>
					<div className="login-stack-group">
						<button type="submit" disabled={customSaving} className="tier-1-btn-primary login-action-btn">
							{customSaving ? "正在保存…" : "保存并接入"}
						</button>
					</div>
				</form>
			</div>
		);
	}

	/* 视图 5：通用 API Key 登录（300px 表单栈） */
	return (
		<div key="api_key" ref={stackRef} tabIndex={-1} className="login-stack login-step-enter" data-step="api_key">
			<header className="login-stack-head">
				<h1>API Key 登录</h1>
				<p>选择提供商并填写 API Key</p>
			</header>
			{picker}
			{error ? (
				<p className="login-message login-message--error login-message--inline" role="alert">
					{error}
				</p>
			) : null}
			{loadFailed ? (
				retryButton
			) : apiFlow ? (
				<OAuthPanel
					key={apiFlow.id}
					method="api_key"
					providerId={provider}
					providerName={selected?.name ?? provider}
					initialBody={apiFlow.body}
					onCancel={() => setApiFlow(null)}
					onSuccess={() => {
						if (!exited.current) void navigate(loginSuccessPath(provider, "api_key", destination));
					}}
				/>
			) : (
				<form className="login-api-form" onSubmit={submit}>
					<div className="login-form-fields">
						{endpointFields}
						<TextField className="login-field" value={apiKey} onChange={setApiKey}>
							<Label>API Key</Label>
							<div className="login-key-field">
								<Input
									className="login-input"
									type={showKey ? "text" : "password"}
									placeholder="输入 API Key"
									autoComplete="off"
									spellCheck={false}
									disabled={loading}
								/>
								<button
									type="button"
									className="btn-icon xs-24 login-key-visibility"
									onClick={() => setShowKey((visible) => !visible)}
									aria-label={showKey ? "隐藏 API Key" : "显示 API Key"}
								>
									{showKey ? <EyeOff size={16} aria-hidden="true" /> : <Eye size={16} aria-hidden="true" />}
								</button>
							</div>
						</TextField>
					</div>
					<div className="login-stack-group">
						<button type="submit" disabled={loading || !provider} className="tier-1-btn-primary login-action-btn">
							登录
						</button>
					</div>
				</form>
			)}
		</div>
	);
}
