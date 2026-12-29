import { Button, Checkbox } from "@heroui/react";
import { ArrowDown, ArrowLeft, ArrowUp, ChevronRight, Eye, EyeOff } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { apiJson } from "../data/api";
import { patchSetting } from "../data/settings-resource-cache";
import {
	focusSettingsStop,
	isEditableSettingsInput,
	SettingsLoadState,
	useSettingsFeedback,
} from "../settings/settings-frame";
import { SettingsSegment } from "../settings/settings-segment";
import { useSettingsResource } from "../settings/use-settings-resource";
import { IconSwap } from "../shell/icon-swap";
import { hasActiveBlockingModal, hasActiveBlockingPopover } from "../shell/input-shortcuts";
import { hasOpenDismissiblePanel } from "../shell/panel-dismiss";
import { useFlipList } from "../shell/use-flip-list";

type WebSearchProviderId = "exa" | "deepseek";

type WebSearchSettingsData = {
	enabled: boolean;
	providerOrder?: WebSearchProviderId[];
	defaultProvider?: WebSearchProviderId;
	deepTimeoutMs: number;
	ssrf: { allowRanges: string[] };
	providers: {
		exa: {
			enabled: boolean;
			hasApiKey: boolean;
			apiKeyTail?: string | null;
			baseUrl: string;
			deepSearchEnabled: boolean;
			deepType: "deep" | "deep-lite" | string;
		};
		deepseek: {
			enabled: boolean;
			hasApiKey: boolean;
			apiKeyTail?: string | null;
			reuseModelApiKey: boolean;
			resolvedModelApiKey: boolean;
			baseUrl: string;
		};
	};
};

type ProbeResult = {
	ok: boolean;
	latencyMs: number;
	message: string;
};

const KNOWN_PROVIDERS: WebSearchProviderId[] = ["exa", "deepseek"];
const ON_OFF_ITEMS = [
	{ id: "on", label: "开启" },
	{ id: "off", label: "关闭" },
] as const;
const DEEP_TYPE_ITEMS = [
	{ id: "deep", label: "标准深度" },
	{ id: "deep-lite", label: "轻量深度" },
] as const;
const DEEP_TIMEOUT_ITEMS = [
	{ id: "45000", label: "45s" },
	{ id: "60000", label: "60s" },
	{ id: "90000", label: "90s" },
	{ id: "120000", label: "120s" },
] as const;

function normalizedOrder(data: WebSearchSettingsData): WebSearchProviderId[] {
	const raw = data.providerOrder ?? (data.defaultProvider ? [data.defaultProvider] : []);
	const out: WebSearchProviderId[] = [];
	for (const p of raw) {
		if (KNOWN_PROVIDERS.includes(p) && !out.includes(p)) out.push(p);
	}
	for (const p of KNOWN_PROVIDERS) {
		if (!out.includes(p)) out.push(p);
	}
	return out;
}

function isOfficialDeepSeekUrl(raw: string): boolean {
	const trimmed = raw.trim();
	if (!trimmed) return true;
	try {
		const url = new URL(trimmed);
		return (
			url.protocol === "https:" &&
			url.hostname.toLowerCase() === "api.deepseek.com" &&
			!url.port &&
			!url.username &&
			!url.password
		);
	} catch {
		return false;
	}
}

export default function ToolsSettings() {
	const state = useSettingsResource<WebSearchSettingsData>("/api/settings/web-search");
	const feedback = useSettingsFeedback();
	const [subpage, setSubpage] = useState<WebSearchProviderId | null>(null);
	const [busy, setBusy] = useState(false);
	const [testing, setTesting] = useState(false);
	const pageRevision = useRef(0);
	const probe = useRef<AbortController | null>(null);
	useEffect(
		() => () => {
			pageRevision.current++;
			probe.current?.abort();
		},
		[],
	);
	const [error, setError] = useState("");

	// Subpage draft state
	const [baseUrl, setBaseUrl] = useState("");
	const [editingKey, setEditingKey] = useState(false);
	const [apiKeyDraft, setApiKeyDraft] = useState("");
	const [showKey, setShowKey] = useState(false);
	const [clearKey, setClearKey] = useState(false);
	const [exaDeepEnabled, setExaDeepEnabled] = useState(false);
	const [exaDeepType, setExaDeepType] = useState<"deep" | "deep-lite">("deep");
	const [exaDeepTimeoutMs, setExaDeepTimeoutMs] = useState(60_000);
	const [dsReuseModelKey, setDsReuseModelKey] = useState(true);
	const backButtonRef = useRef<HTMLButtonElement>(null);
	const returnProviderRef = useRef<WebSearchProviderId | null>(null);
	const providerCfgRefs = useRef<Map<WebSearchProviderId, HTMLButtonElement>>(new Map());

	function openSubpage(pid: WebSearchProviderId) {
		if (!state.data) return;
		returnProviderRef.current = pid;
		setSubpage(pid);
		setEditingKey(false);
		setApiKeyDraft("");
		setShowKey(false);
		setClearKey(false);
		setError("");
		if (pid === "exa") {
			const exa = state.data.providers.exa;
			setBaseUrl(exa.baseUrl || "https://api.exa.ai");
			setExaDeepEnabled(Boolean(exa.deepSearchEnabled && exa.hasApiKey));
			setExaDeepType(exa.deepType === "deep-lite" ? "deep-lite" : "deep");
			setExaDeepTimeoutMs(state.data.deepTimeoutMs || 60_000);
		} else {
			const ds = state.data.providers.deepseek;
			setBaseUrl(ds.baseUrl || "https://api.deepseek.com");
			setDsReuseModelKey(Boolean(ds.reuseModelApiKey));
		}
		requestAnimationFrame(() => {
			if (backButtonRef.current) focusSettingsStop(backButtonRef.current);
		});
	}

	const closeSubpage = useCallback(() => {
		const returnPid = returnProviderRef.current;
		pageRevision.current++;
		probe.current?.abort();
		probe.current = null;
		setTesting(false);
		setSubpage(null);
		setEditingKey(false);
		setApiKeyDraft("");
		setShowKey(false);
		setClearKey(false);
		setError("");
		if (returnPid) {
			requestAnimationFrame(() => {
				const btn = providerCfgRefs.current.get(returnPid);
				if (btn) focusSettingsStop(btn);
			});
		}
	}, []);

	useEffect(() => {
		if (!subpage) return;
		const onKeyDown = (event: KeyboardEvent) => {
			if (
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229 ||
				event.altKey ||
				event.ctrlKey ||
				event.metaKey ||
				event.shiftKey ||
				event.repeat
			) {
				return;
			}
			if (
				hasOpenDismissiblePanel() ||
				hasActiveBlockingModal(document) ||
				hasActiveBlockingPopover(document) ||
				document.querySelector(
					'.palette-scrim, .standby-scrim, [role="dialog"], [role="alertdialog"], [role="menu"]',
				)
			) {
				return;
			}
			const active = document.activeElement as HTMLElement | null;
			const isBrowseInput = active instanceof HTMLInputElement && active.dataset.kbdNav === "true";
			if (event.key === "Escape") {
				if (isEditableSettingsInput(active) && !isBrowseInput) return;
				event.preventDefault();
				event.stopPropagation();
				closeSubpage();
			} else if (event.key === "Backspace") {
				if (active && (isEditableSettingsInput(active) || active.tagName === "TEXTAREA")) return;
				event.preventDefault();
				event.stopPropagation();
				closeSubpage();
			}
		};
		window.addEventListener("keydown", onKeyDown, true);
		return () => window.removeEventListener("keydown", onKeyDown, true);
	}, [subpage, closeSubpage]);

	async function patchImmediate(patch: Record<string, unknown>) {
		if (!state.data || busy) return;
		setBusy(true);
		try {
			await patchSetting<WebSearchSettingsData>("/api/settings/web-search", patch);
			feedback();
		} catch (cause) {
			feedback(cause instanceof Error ? cause.message : "保存工具配置失败", "warning");
		} finally {
			setBusy(false);
		}
	}

	const order = state.data ? normalizedOrder(state.data) : [];
	const providerFlip = useFlipList(order.join("|"));

	async function moveProvider(idx: number, delta: number) {
		if (!state.data || busy) return;
		const nextOrder = [...normalizedOrder(state.data)];
		const target = idx + delta;
		if (target < 0 || target >= nextOrder.length) return;
		const movingId = nextOrder[idx];
		providerFlip.capture();
		const [item] = nextOrder.splice(idx, 1);
		nextOrder.splice(target, 0, item);
		if (
			document.activeElement instanceof HTMLElement &&
			document.activeElement.classList.contains("settings-model-arrow") &&
			((target === 0 && delta < 0) || (target === nextOrder.length - 1 && delta > 0))
		) {
			requestAnimationFrame(() => {
				const altAction = delta < 0 ? "down" : "up";
				const sibling = document.querySelector<HTMLElement>(
					`.settings-model-arrow[data-provider="${CSS.escape(movingId)}"][data-dir="${altAction}"]`,
				);
				sibling?.focus();
			});
		}
		await patchImmediate({ providerOrder: nextOrder });
	}

	async function runProbe() {
		if (!subpage || testing || busy) return;
		const controller = new AbortController();
		probe.current = controller;
		setTesting(true);
		setError("");
		try {
			const body: Record<string, unknown> = { provider: subpage };
			if (apiKeyDraft.trim()) body.apiKey = apiKeyDraft.trim();
			else if (clearKey) body.clearApiKey = true;
			if (baseUrl.trim()) body.baseUrl = baseUrl.trim();
			if (subpage === "deepseek") body.reuseModelApiKey = isOfficialDeepSeekUrl(baseUrl) && dsReuseModelKey;
			const result = await apiJson<ProbeResult>("/api/settings/web-search/test", {
				method: "POST",
				body,
				signal: controller.signal,
			});
			if (controller.signal.aborted) return;
			if (result.ok) {
				feedback(`${result.message}（${result.latencyMs} ms）`);
			} else {
				setError(result.message || "连接测试失败，请检查配置。");
			}
		} catch (cause) {
			if (!controller.signal.aborted)
				setError(cause instanceof Error ? cause.message : "连接测试失败，请稍后重试。");
		} finally {
			if (probe.current === controller) {
				probe.current = null;
				setTesting(false);
			}
		}
	}

	async function saveSubpage() {
		if (!subpage || !state.data || busy) return;
		const revision = pageRevision.current;
		setBusy(true);
		setError("");
		try {
			const providerPatch: Record<string, unknown> = {};
			const trimmedUrl = baseUrl.trim();
			if (trimmedUrl) providerPatch.baseUrl = trimmedUrl;
			if (clearKey) {
				providerPatch.clearApiKey = true;
			} else if (apiKeyDraft.trim()) {
				providerPatch.apiKey = apiKeyDraft.trim();
			}
			const rootPatch: Record<string, unknown> = {};
			if (subpage === "exa") {
				const effectiveHasKey = Boolean(apiKeyDraft.trim() || (!clearKey && state.data.providers.exa.hasApiKey));
				const deepEnabled = effectiveHasKey && exaDeepEnabled;
				providerPatch.deepSearchEnabled = deepEnabled;
				if (deepEnabled) {
					providerPatch.deepType = exaDeepType;
					rootPatch.deepTimeoutMs = exaDeepTimeoutMs;
				}
				rootPatch.providers = { exa: providerPatch };
			} else {
				providerPatch.reuseModelApiKey = isOfficialDeepSeekUrl(trimmedUrl) && dsReuseModelKey;
				rootPatch.providers = { deepseek: providerPatch };
			}
			await patchSetting<WebSearchSettingsData>("/api/settings/web-search", rootPatch);
			if (revision !== pageRevision.current) return;
			closeSubpage();
			feedback("工具配置已保存");
		} catch (cause) {
			if (revision === pageRevision.current)
				setError(cause instanceof Error ? cause.message : "保存工具配置失败，请检查输入。");
		} finally {
			setBusy(false);
		}
	}

	if (!state.data) {
		return <SettingsLoadState {...state} onRetry={() => void state.refresh()} />;
	}

	const data = state.data;
	const allowTun = (data.ssrf?.allowRanges?.length ?? 0) > 0;

	if (subpage) {
		const isExa = subpage === "exa";
		const title = isExa ? "Exa" : "DeepSeek 联网搜索";
		const hasSavedKey = isExa
			? Boolean(data.providers.exa.hasApiKey && !clearKey)
			: Boolean(data.providers.deepseek.hasApiKey && !clearKey);
		const savedTail = isExa ? data.providers.exa.apiKeyTail : data.providers.deepseek.apiKeyTail;
		const effectiveExaHasKey = Boolean(apiKeyDraft.trim() || hasSavedKey);
		const dsOfficial = isOfficialDeepSeekUrl(baseUrl);
		const dsReuseEffective = dsOfficial && dsReuseModelKey;
		const ready = isExa
			? effectiveExaHasKey
			: Boolean(
					apiKeyDraft.trim() || hasSavedKey || (dsReuseEffective && data.providers.deepseek.resolvedModelApiKey),
				);
		const statusLabel = isExa ? (ready ? "已就绪" : "免费托管") : ready ? "已就绪" : "未配置密钥";
		const maskedText = hasSavedKey
			? `${isExa ? "exa-" : "sk-"}••••••••${savedTail ?? "••••"}`
			: isExa
				? "未配置，当前使用免费托管"
				: dsReuseEffective
					? "未配置，当前复用模型密钥"
					: "未配置";

		return (
			<div key={`subpage-${subpage}`} className="settings-subpage-enter" data-settings-subpage="true">
				<div className="settings-subpage-head">
					<button ref={backButtonRef} type="button" className="settings-back" onClick={closeSubpage}>
						<ArrowLeft size={14} aria-hidden="true" />
						<span>工具配置</span>
					</button>
					<div className="settings-page-heading">
						<div className="settings-page-title-group">
							<div className="settings-page-title-row">
								<h2>{title}</h2>
								<span className="settings-status-inline">
									<span
										className="settings-status-dot"
										style={ready ? undefined : { background: "var(--text-muted)" }}
									/>
									{statusLabel}
								</span>
							</div>
						</div>
					</div>
				</div>

				<div className="settings-custom-form">
					<div className="settings-custom-fields">
						<div className="settings-custom-field" style={{ minHeight: 52 }}>
							<span className="settings-custom-field-label">服务地址</span>
							<div className="settings-custom-field-control">
								<input
									type="url"
									value={baseUrl}
									aria-label="服务地址"
									placeholder={isExa ? "https://api.exa.ai" : "https://api.deepseek.com"}
									onChange={(event) => {
										const next = event.target.value;
										setBaseUrl(next);
										if (!isExa && !isOfficialDeepSeekUrl(next)) setDsReuseModelKey(false);
										setError("");
									}}
								/>
							</div>
						</div>

						{!isExa && (
							<div className="settings-custom-field" style={{ minHeight: 52, opacity: dsOfficial ? 1 : 0.45 }}>
								<span className="settings-custom-field-label">复用模型密钥</span>
								<div className="settings-custom-field-control">
									<Checkbox
										className="settings-check-box settings-check-box--labeled"
										isSelected={dsReuseEffective}
										isDisabled={!dsOfficial}
										onChange={(selected) => setDsReuseModelKey(selected)}
									>
										<Checkbox.Control>
											<Checkbox.Indicator>
												<svg
													viewBox="0 0 24 24"
													fill="none"
													stroke="currentColor"
													strokeWidth="2"
													strokeLinecap="round"
													strokeLinejoin="round"
													aria-hidden="true"
												>
													<path d="M20 6 9 17 4 12" pathLength="1" />
												</svg>
											</Checkbox.Indicator>
										</Checkbox.Control>
										<Checkbox.Content>
											<span style={{ fontSize: "var(--font-ui)", color: "var(--text-primary)" }}>
												{!dsOfficial
													? "仅官方服务地址支持复用模型密钥"
													: data.providers.deepseek.resolvedModelApiKey
														? "复用「提供商 · DeepSeek」密钥（已检测到可用密钥）"
														: "复用「提供商 · DeepSeek」密钥（未检测到模型密钥）"}
											</span>
										</Checkbox.Content>
									</Checkbox>
								</div>
							</div>
						)}

						<div className="settings-custom-field" style={{ minHeight: 52 }}>
							<span className="settings-custom-field-label">{isExa ? "API 密钥" : "独立 API 密钥"}</span>
							<div className="settings-custom-field-control">
								{editingKey ? (
									<div className="settings-custom-key">
										<input
											type={showKey ? "text" : "password"}
											autoComplete="off"
											spellCheck={false}
											placeholder="输入 API 密钥…"
											value={apiKeyDraft}
											onChange={(event) => {
												setApiKeyDraft(event.target.value);
												if (event.target.value.trim()) setClearKey(false);
												setError("");
											}}
										/>
										<button
											type="button"
											aria-label={showKey ? "隐藏密钥" : "显示密钥"}
											onClick={() => setShowKey((prev) => !prev)}
										>
											<IconSwap
												active={showKey}
												size={15}
												idle={<Eye size={15} aria-hidden="true" />}
												swapped={<EyeOff size={15} aria-hidden="true" />}
											/>
										</button>
									</div>
								) : (
									<span
										style={{
											fontSize: "var(--font-ui)",
											color: hasSavedKey ? "var(--text-primary)" : "var(--text-muted)",
										}}
									>
										{maskedText}
									</span>
								)}
							</div>
							<div className="settings-section-actions">
								<button
									type="button"
									className="settings-inline-action"
									aria-disabled={testing || busy || undefined}
									onClick={() => {
										if (testing || busy) return;
										void runProbe();
									}}
								>
									{testing ? "测试中…" : "测试连接"}
								</button>
								<button
									type="button"
									className="settings-inline-action settings-inline-action--primary"
									aria-disabled={busy || undefined}
									onClick={() => {
										if (busy) return;
										setEditingKey((prev) => {
											if (prev) setApiKeyDraft("");
											return !prev;
										});
									}}
								>
									{editingKey ? "取消输入" : hasSavedKey ? "更换密钥" : "配置密钥"}
								</button>
								{hasSavedKey && (
									<button
										type="button"
										className="settings-inline-action"
										aria-disabled={busy || undefined}
										onClick={(event) => {
											if (busy) return;
											const sibling = event.currentTarget.previousElementSibling as HTMLElement | null;
											setClearKey(true);
											setEditingKey(false);
											setApiKeyDraft("");
											if (isExa) setExaDeepEnabled(false);
											requestAnimationFrame(() => focusSettingsStop(sibling));
										}}
									>
										清除
									</button>
								)}
							</div>
						</div>
					</div>

					{error && (
						<p className="settings-load-error" role="alert">
							{error}
						</p>
					)}

					{isExa && (
						<section className="settings-section" aria-label="深度检索">
							<header>
								<div className="settings-section-title-row">
									<h3>深度检索</h3>
									{!effectiveExaHasKey && (
										<span className="settings-section-count">配置 API 密钥后可启用</span>
									)}
								</div>
							</header>
							<div className="settings-custom-fields">
								<div
									className="settings-custom-field"
									style={{ minHeight: 52, opacity: effectiveExaHasKey ? 1 : 0.45 }}
								>
									<span className="settings-custom-field-label">启用深度检索</span>
									<div className="settings-custom-field-control">
										<Checkbox
											className="settings-check-box settings-check-box--labeled"
											isSelected={effectiveExaHasKey && exaDeepEnabled}
											isDisabled={!effectiveExaHasKey}
											onChange={(selected) => setExaDeepEnabled(selected)}
										>
											<Checkbox.Control>
												<Checkbox.Indicator>
													<svg
														viewBox="0 0 24 24"
														fill="none"
														stroke="currentColor"
														strokeWidth="2"
														strokeLinecap="round"
														strokeLinejoin="round"
														aria-hidden="true"
													>
														<path d="M20 6 9 17 4 12" pathLength="1" />
													</svg>
												</Checkbox.Indicator>
											</Checkbox.Control>
											<Checkbox.Content>
												<span style={{ fontSize: "var(--font-ui)", color: "var(--text-primary)" }}>
													允许调用 Exa 深度检索模式
												</span>
											</Checkbox.Content>
										</Checkbox>
									</div>
								</div>

								{effectiveExaHasKey && exaDeepEnabled && (
									<>
										<div className="settings-custom-field" style={{ minHeight: 52 }}>
											<span className="settings-custom-field-label">深度档位</span>
											<SettingsSegment
												label="深度档位"
												value={exaDeepType === "deep-lite" ? "deep-lite" : "deep"}
												items={DEEP_TYPE_ITEMS}
												busy={busy}
												onChange={(val) => setExaDeepType(val === "deep-lite" ? "deep-lite" : "deep")}
											/>
										</div>
										<div className="settings-custom-field" style={{ minHeight: 52 }}>
											<span className="settings-custom-field-label">深度超时</span>
											<SettingsSegment
												label="深度超时"
												value={String(exaDeepTimeoutMs)}
												items={DEEP_TIMEOUT_ITEMS}
												busy={busy}
												onChange={(val) => setExaDeepTimeoutMs(Number(val))}
											/>
										</div>
									</>
								)}
							</div>
						</section>
					)}

					<div className="settings-custom-actions">
						<Button
							variant="secondary"
							aria-disabled={busy || undefined}
							onPress={() => {
								if (busy) return;
								closeSubpage();
							}}
						>
							取消
						</Button>
						<Button
							variant="primary"
							aria-disabled={busy || undefined}
							onPress={() => {
								if (busy) return;
								void saveSubpage();
							}}
						>
							{busy ? "保存中…" : "保存变更"}
						</Button>
					</div>
				</div>
			</div>
		);
	}

	return (
		<div key="tools-main" className="settings-subpage-enter">
			<section className="settings-section" aria-label="联网检索">
				<header>
					<div className="settings-section-title-row">
						<h3>联网检索</h3>
					</div>
				</header>
				<div className="settings-flat-list">
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>启用联网检索</span>
						</div>
						<SettingsSegment
							label="启用联网检索"
							value={data.enabled ? "on" : "off"}
							items={ON_OFF_ITEMS}
							busy={busy}
							onChange={(val) => void patchImmediate({ enabled: val === "on" })}
						/>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-inline">
							<span>放行 TUN 代理网段</span>
							<span className="settings-section-count">198.18.0.0/15</span>
						</div>
						<SettingsSegment
							label="放行 TUN 代理网段"
							value={allowTun ? "on" : "off"}
							items={ON_OFF_ITEMS}
							busy={busy}
							onChange={(val) =>
								void patchImmediate({ ssrf: { allowRanges: val === "on" ? ["198.18.0.0/15"] : [] } })
							}
						/>
					</div>
				</div>
			</section>

			<section className="settings-section" aria-label="检索提供商">
				<header>
					<div className="settings-section-title-row">
						<h3>检索提供商</h3>
						<span className="settings-section-count">按顺序调用，失败时自动顺延</span>
					</div>
				</header>
				<div className="settings-flat-list settings-services">
					{order.map((pid, idx) => {
						const isExa = pid === "exa";
						const title = isExa ? "Exa" : "DeepSeek 联网搜索";
						const enabled = isExa ? data.providers.exa.enabled : data.providers.deepseek.enabled;
						const status = isExa
							? !enabled
								? "已停用"
								: data.providers.exa.hasApiKey && data.providers.exa.deepSearchEnabled
									? "已配置密钥 · 深度检索已启用"
									: data.providers.exa.hasApiKey
										? "已配置密钥 · 常规检索"
										: "免费托管 · 免配可用"
							: !enabled
								? "已停用"
								: data.providers.deepseek.hasApiKey
									? "已配置独立密钥 · 已就绪"
									: data.providers.deepseek.reuseModelApiKey && data.providers.deepseek.resolvedModelApiKey
										? "复用模型密钥 · 已就绪"
										: data.providers.deepseek.reuseModelApiKey
											? "复用模型密钥 · 未检测到模型密钥"
											: "未配置密钥";
						return (
							<div
								key={pid}
								ref={providerFlip.register(pid)}
								className="settings-flat-row settings-service-row"
								style={{ gap: "var(--space-component)" }}
							>
								<Checkbox
									aria-label={`启用 ${title}`}
									className="settings-check-box"
									isSelected={enabled}
									aria-disabled={busy || undefined}
									onChange={(selected) => {
										if (busy) return;
										void patchImmediate({ providers: { [pid]: { enabled: selected } } });
									}}
								>
									<Checkbox.Content>
										<Checkbox.Control>
											<Checkbox.Indicator>
												<svg
													viewBox="0 0 24 24"
													fill="none"
													stroke="currentColor"
													strokeWidth="2"
													strokeLinecap="round"
													strokeLinejoin="round"
													aria-hidden="true"
												>
													<path d="M20 6 9 17 4 12" pathLength="1" />
												</svg>
											</Checkbox.Indicator>
										</Checkbox.Control>
									</Checkbox.Content>
								</Checkbox>
								<div className="settings-row-copy">
									<span className="settings-service-name" style={{ fontWeight: 500 }}>
										{title}
									</span>
									<span className="settings-description">{status}</span>
								</div>
								<div className="settings-model-reorder">
									<button
										type="button"
										className="settings-model-arrow"
										data-provider={pid}
										data-dir="up"
										aria-label={`上移 ${title}`}
										aria-disabled={idx === 0 || busy || undefined}
										disabled={idx === 0}
										onClick={() => {
											if (!busy) void moveProvider(idx, -1);
										}}
									>
										<ArrowUp size={14} aria-hidden="true" />
									</button>
									<button
										type="button"
										className="settings-model-arrow"
										data-provider={pid}
										data-dir="down"
										aria-label={`下移 ${title}`}
										aria-disabled={idx === order.length - 1 || busy || undefined}
										disabled={idx === order.length - 1}
										onClick={() => {
											if (!busy) void moveProvider(idx, 1);
										}}
									>
										<ArrowDown size={14} aria-hidden="true" />
									</button>
								</div>
								<button
									ref={(node) => {
										if (node) providerCfgRefs.current.set(pid, node);
										else providerCfgRefs.current.delete(pid);
									}}
									type="button"
									className="settings-inline-action"
									onClick={() => openSubpage(pid)}
								>
									<span>配置</span>
									<ChevronRight size={14} aria-hidden="true" />
								</button>
							</div>
						);
					})}
				</div>
			</section>
		</div>
	);
}
