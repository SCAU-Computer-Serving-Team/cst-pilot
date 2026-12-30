import { Input, Label, ListBox, Select, TextField } from "@heroui/react";
import { ChevronDown, ClipboardPaste, ExternalLink, RefreshCw } from "lucide-react";
import { QRCodeSVG } from "qrcode.react";
import { type FormEvent, type MouseEvent, useEffect, useRef, useState } from "react";
import { type OauthPrompt, respondOauthLogin } from "../data/api";
import { usePanelDismiss } from "../shell/panel-dismiss";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { finishAuthorization, hasLocalCallback, openAuthorization } from "./oauth-window";
import { CSTOA_PROVIDER } from "./providers";
import { useOAuth } from "./use-oauth";

function PromptField({
	providerId,
	flowId,
	prompt,
	onAccepted,
	standalone,
	method,
	onCancel,
}: {
	providerId: string;
	flowId: string;
	prompt: OauthPrompt;
	onAccepted: () => Promise<void>;
	standalone: boolean;
	method: "oauth" | "api_key";
	onCancel?: () => void;
}) {
	const [value, setValue] = useState("");
	const [choiceOpen, setChoiceOpen] = useState(false);
	const choiceTrigger = useRef<HTMLButtonElement>(null);
	const shell = useWorkspaceShell();
	usePanelDismiss(choiceOpen, () => setChoiceOpen(false), undefined, choiceTrigger);
	useEffect(() => {
		if (shell?.appActive) setChoiceOpen(false);
	}, [shell?.appActive]);
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState("");
	async function submit(event: FormEvent<HTMLFormElement>) {
		event.preventDefault();
		if (busy || (prompt.type !== "text" && !value.trim())) return;
		setBusy(true);
		try {
			await respondOauthLogin(providerId, flowId, prompt.id, value, method);
			setValue("");
			await onAccepted();
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "授权信息未提交，请重试。");
		} finally {
			setBusy(false);
		}
	}
	return (
		<form className="oauth-prompt" onSubmit={submit}>
			{prompt.type === "select" ? (
				<Select
					isOpen={choiceOpen}
					onOpenChange={setChoiceOpen}
					className="login-field login-provider"
					selectedKey={value || null}
					onSelectionChange={(key) => setValue(key == null ? "" : String(key))}
					isDisabled={busy}
				>
					<Label>{prompt.message}</Label>
					<Select.Trigger ref={choiceTrigger} className="login-input">
						<Select.Value>
							{prompt.options.find((option) => option.id === value)?.label ?? "选择账号或组织"}
						</Select.Value>
						<ChevronDown size={14} aria-hidden="true" />
					</Select.Trigger>
					<Select.Popover
						className="tier-2-glass tier-2-menu login-provider-popover"
						placement="bottom start"
						offset={6}
					>
						<ListBox className="tier-2-menu-list login-provider-list">
							{prompt.options.map((option) => (
								<ListBox.Item
									key={option.id}
									id={option.id}
									textValue={option.label}
									className="menu-row login-provider-option"
								>
									{option.label}
								</ListBox.Item>
							))}
						</ListBox>
					</Select.Popover>
				</Select>
			) : (
				<TextField className="login-field" value={value} onChange={setValue} isDisabled={busy}>
					<Label>{prompt.type === "manual_code" ? "授权码或回调地址" : prompt.message}</Label>
					{prompt.type === "manual_code" ? (
						<div className="login-key-field">
							<Input
								className="login-input"
								type="text"
								placeholder="粘贴授权码或回调地址"
								autoComplete="off"
								spellCheck={false}
							/>
							<button
								type="button"
								className="btn-icon xs-24 login-key-visibility"
								aria-label="从剪贴板粘贴"
								disabled={busy}
								onClick={() => {
									void navigator.clipboard
										?.readText()
										.then((text) => {
											const trimmed = text.trim();
											if (trimmed) {
												setValue(trimmed);
												setError("");
											}
										})
										.catch(() => {
											setError("无法读取剪贴板，请手动粘贴。");
										});
								}}
							>
								<ClipboardPaste size={16} aria-hidden="true" />
							</button>
						</div>
					) : (
						<Input
							className="login-input"
							type={prompt.type === "secret" ? "password" : "text"}
							placeholder={prompt.placeholder}
							autoComplete="off"
							spellCheck={false}
						/>
					)}
				</TextField>
			)}
			{error && (
				<p className="login-message login-message--inline login-message--error" role="alert">
					{error}
				</p>
			)}
			<div className="provider-form-actions">
				{standalone || (method === "api_key" && onCancel) ? (
					<button type="button" className="btn-ghost provider-cancel" onClick={onCancel}>
						取消
					</button>
				) : null}
				<button
					type="submit"
					className="tier-1-btn-primary login-submit"
					disabled={prompt.type !== "text" && !value.trim()}
					aria-disabled={busy || undefined}
				>
					{busy ? "正在提交…" : "继续"}
				</button>
			</div>
		</form>
	);
}

export function OAuthPanel({
	providerId,
	providerName,
	standalone = false,
	method = "oauth",
	initialBody,
	onCancel,
	onSuccess,
}: {
	providerId: string;
	providerName: string;
	standalone?: boolean;
	method?: "oauth" | "api_key";
	initialBody?: { key?: string; baseUrl?: string; accountId?: string; gatewayId?: string };
	onCancel?: () => void;
	onSuccess: () => void;
}) {
	const authorizationWindow = useRef<Window | null>(null);
	const { status, busy, expiresAt, connectionError, restart, cancel, sync } = useOAuth(
		providerId,
		() => {
			finishAuthorization(authorizationWindow.current);
			authorizationWindow.current = null;
			onSuccess();
		},
		method,
		initialBody,
	);
	const localCallback = !!status.authUrl && hasLocalCallback(status.authUrl.url);
	function authorize(event: MouseEvent<HTMLAnchorElement>) {
		if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
		const popup = openAuthorization(event.currentTarget.href);
		if (!popup) return; // 弹窗被拦截时保留链接的新标签页行为。
		event.preventDefault();
		authorizationWindow.current?.close();
		authorizationWindow.current = popup;
	}
	useEffect(
		() => () => {
			authorizationWindow.current?.close();
		},
		[],
	);
	const [clock, setClock] = useState(() => Date.now());
	useEffect(() => {
		if (!expiresAt || status.state !== "pending") return;
		let timer: number | null = null;
		const stop = () => {
			if (timer !== null) {
				window.clearInterval(timer);
				timer = null;
			}
		};
		const start = () => {
			const now = Date.now();
			setClock(now);
			if (expiresAt <= now || document.hidden) return;
			if (timer === null) {
				timer = window.setInterval(() => {
					const tick = Date.now();
					setClock(tick);
					if (expiresAt <= tick) stop();
				}, 1000);
			}
		};
		const onVisibility = () => {
			if (document.hidden) stop();
			else start();
		};
		start();
		document.addEventListener("visibilitychange", onVisibility);
		return () => {
			stop();
			document.removeEventListener("visibilitychange", onVisibility);
		};
	}, [expiresAt, status.state]);
	const remaining = expiresAt ? Math.max(0, Math.ceil((expiresAt - clock) / 1000)) : 0;
	const expired = status.state === "pending" && !!status.deviceCode && remaining <= 0;
	const terminal = status.state === "failed" || status.state === "cancelled" || expired;
	const error = connectionError || status.error;
	const team = method === "oauth" && providerId === CSTOA_PROVIDER;
	const returnToApiKeyForm = method === "api_key" && !!onCancel;
	function cancelFlow() {
		if (returnToApiKeyForm) {
			void cancel();
			onCancel();
		} else if (standalone) {
			onCancel?.();
		} else {
			void cancel();
		}
	}
	return (
		<div className={`login-fields ${team || status.deviceCode ? "login-fields--qr" : "login-fields--oauth"}`}>
			{error && (
				<p className="login-message login-message--inline login-message--error" role="alert">
					{error}
				</p>
			)}
			{status.state === "idle" && (
				<output className="login-message login-message--inline">
					{team ? "正在获取二维码…" : method === "api_key" ? "正在验证密钥…" : "正在获取授权信息…"}
				</output>
			)}
			{terminal ? (
				<>
					{!error && (
						<output className="login-message login-message--inline">
							{expired ? "二维码已过期" : status.state === "cancelled" ? "已取消" : "登录未完成"}
						</output>
					)}
					<button
						type="button"
						className="tier-1-btn-primary login-action-btn"
						aria-disabled={busy || undefined}
						onClick={() => {
							if (busy) return;
							if (returnToApiKeyForm) onCancel();
							else void restart();
						}}
					>
						{team ? "重新获取二维码" : returnToApiKeyForm ? "重新输入密钥" : "重新授权"}
					</button>
				</>
			) : (
				<>
					{status.deviceCode && (
						<div className="login-qr">
							<div className="login-qr-box">
								<QRCodeSVG
									value={status.deviceCode.verificationUri}
									size={148}
									level="M"
									bgColor="#ffffff"
									fgColor="#111111"
									title={team ? "OA 授权二维码" : `${providerName} 授权二维码`}
								/>
							</div>
							{team ? (
								<div className="login-qr-status">
									<span className="login-qr-dot" aria-hidden="true" />
									<span className="login-qr-countdown">
										等待扫码 · {String(Math.floor(remaining / 60)).padStart(2, "0")}:
										{String(remaining % 60).padStart(2, "0")}
									</span>
									<span className="login-qr-sep" aria-hidden="true" />
									<button
										type="button"
										className="login-qr-refresh"
										aria-disabled={busy || undefined}
										onClick={() => {
											if (busy) return;
											void restart();
										}}
									>
										<RefreshCw size={12} className={busy ? "icon-spin" : undefined} aria-hidden="true" />
										刷新
									</button>
								</div>
							) : (
								<>
									<p className="login-qr-hint">扫码授权</p>
									<p className="login-qr-code">授权码：{status.deviceCode.userCode}</p>
									<p className="login-qr-countdown">
										二维码剩余 {Math.floor(remaining / 60)}:{String(remaining % 60).padStart(2, "0")}
									</p>
									<a
										onClick={authorize}
										className="tier-1-btn-outline oauth-auth-link"
										href={status.deviceCode.verificationUri}
										target="_blank"
										rel="noopener noreferrer"
									>
										打开授权页面 <ExternalLink size={14} aria-hidden="true" />
									</a>
								</>
							)}
						</div>
					)}
					{status.authUrl && (
						<div className="oauth-authorization">
							<a
								className="tier-1-btn-outline oauth-auth-link"
								onClick={authorize}
								href={status.authUrl.url}
								target="_blank"
								rel="noopener noreferrer"
							>
								打开授权页面 <ExternalLink size={16} aria-hidden="true" />
							</a>
						</div>
					)}
					{status.prompt &&
						status.flowId &&
						(localCallback && status.prompt.type === "manual_code" ? (
							<details className="oauth-manual" key={status.prompt.id}>
								<summary>手动输入</summary>
								<PromptField
									providerId={providerId}
									flowId={status.flowId}
									prompt={status.prompt}
									onAccepted={sync}
									standalone={false}
									method={method}
								/>
							</details>
						) : (
							<PromptField
								key={status.prompt.id}
								providerId={providerId}
								flowId={status.flowId}
								prompt={status.prompt}
								onAccepted={sync}
								standalone={standalone}
								method={method}
								onCancel={cancelFlow}
							/>
						))}
					{status.state === "pending" && !status.prompt && !status.deviceCode && (
						<output className="login-message login-message--inline">
							{status.authUrl
								? "等待授权…"
								: status.message || (method === "api_key" ? "正在验证密钥…" : "等待授权…")}
						</output>
					)}
					{status.links?.map((link) => (
						<a
							key={link.url}
							className="tier-1-btn-outline oauth-auth-link"
							href={link.url}
							target="_blank"
							rel="noopener noreferrer"
						>
							{link.label || "查看授权说明"}
						</a>
					))}
					{status.state === "pending" &&
						(!standalone || !status.prompt || localCallback) &&
						(!team || !status.deviceCode) && (
							<div className="login-qr-actions">
								{team && (
									<button
										type="button"
										className="btn-ghost"
										aria-disabled={busy || undefined}
										onClick={() => {
											if (busy) return;
											void restart();
										}}
									>
										刷新二维码
									</button>
								)}
								<button
									type="button"
									className="btn-ghost"
									aria-disabled={busy || undefined}
									onClick={() => {
										if (busy) return;
										cancelFlow();
									}}
								>
									取消
								</button>
							</div>
						)}
				</>
			)}
		</div>
	);
}
