import { KeyRound, LogOut, ScanQrCode, TriangleAlert } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Link } from "react-router";
import "../settings/settings.css";
import { loginPath } from "../auth/providers";
import { formatQuotaBalance } from "../composer/quota-format";
import { useProviderQuota } from "../composer/use-quota";
import type { AccountStatus } from "../data/api";
import { restorePreviousFocus, useAnimatedDialogClose, useStandbyDialogClose } from "../shell/app-dialogs";
import { useDialogFocusTrap } from "../shell/dialog-focus";
import { type DialogActionItem, KbdFocusOverlay, useDialogActionNav } from "../shell/kbd-focus";
import { ModalShell } from "../shell/modal-shell";
import { useSmoothWheel } from "../shell/smooth-wheel";

const LOGOUT_DIALOG_ACTIONS: readonly DialogActionItem[] = [
	{ id: "cancel", tone: "neutral" },
	{ id: "confirm", tone: "danger" },
];

function LogoutConfirmDialog({
	busy,
	onCancel,
	onConfirm,
}: {
	busy: boolean;
	onCancel: () => void;
	onConfirm: () => Promise<void> | void;
}) {
	const dialog = useRef<HTMLDialogElement>(null);
	const cancel = useRef<HTMLButtonElement>(null);
	const { requestClose, closing } = useAnimatedDialogClose(dialog);
	const actionNav = useDialogActionNav(LOGOUT_DIALOG_ACTIONS, { initialId: "cancel", disabled: busy || closing });
	useDialogFocusTrap(dialog, cancel);
	useStandbyDialogClose(dialog, onCancel);
	useEffect(() => {
		const previous = document.activeElement;
		const element = dialog.current;
		element?.showModal();
		cancel.current?.focus();
		return () => restorePreviousFocus(element, previous);
	}, []);
	return (
		<ModalShell
			dialogRef={dialog}
			size="compact"
			titleId="account-logout-dialog-title"
			descriptionId="account-logout-dialog-description"
			title="确认退出 CSTOA？"
			titleIcon={<TriangleAlert size={16} aria-hidden="true" />}
			titleTone="danger"
			hasCancel
			closing={closing}
			onKeyDown={actionNav.onDialogKeyDown}
			onCancel={() => {
				if (!busy && !closing) requestClose(onCancel);
			}}
			footerRef={actionNav.containerRef}
			footerKbdActive={actionNav.kbdActive}
			footer={
				<>
					<button
						type="button"
						ref={actionNav.registerButton("cancel", cancel)}
						className="tier-1-btn-outline"
						disabled={busy || closing}
						onPointerDown={actionNav.onButtonPointerDown}
						onFocus={() => actionNav.onButtonFocus("cancel")}
						onClick={() => requestClose(onCancel)}
					>
						<span className="cjk">取消</span>
					</button>
					<button
						type="button"
						ref={actionNav.registerButton("confirm")}
						className="tier-1-btn-danger solid-danger exit-confirm"
						disabled={busy || closing}
						onPointerDown={actionNav.onButtonPointerDown}
						onFocus={() => actionNav.onButtonFocus("confirm")}
						onClick={() => {
							const result = onConfirm();
							if (result && typeof result.then === "function") {
								void result.then(
									() => requestClose(onCancel),
									() => requestClose(onCancel),
								);
							} else {
								requestClose(onCancel);
							}
						}}
					>
						<span className="cjk">{busy ? "正在退出…" : "退出 CSTOA"}</span>
					</button>
					<KbdFocusOverlay
						containerRef={actionNav.containerRef}
						itemRefs={actionNav.itemRefs}
						targetId={actionNav.targetId}
						style={actionNav.kbdStyle}
						tone={actionNav.activeTone}
						railPlacement="bottom"
						bracketOutset={3}
					/>
				</>
			}
		>
			<p id="account-logout-dialog-description" className="exit-description">
				退出后将清除本机 CSTOA 登录凭据，可随时重新扫码或通过密钥登录。
			</p>
		</ModalShell>
	);
}

export function AccountView({
	account,
	loading,
	error,
	working,
	onRetry,
	onLogout,
}: {
	account: AccountStatus | null;
	loading: boolean;
	error: string;
	working: boolean;
	onRetry: () => void;
	onLogout: () => Promise<void> | void;
}) {
	const scrollRef = useRef<HTMLDivElement>(null);
	useSmoothWheel(scrollRef);
	const [confirmingLogout, setConfirmingLogout] = useState(false);
	const usable = !!account?.signedIn && !account.requiresLogin;
	const { quota, loading: quotaLoading, retry: retryQuota } = useProviderQuota("cstoa", usable);
	const balance = formatQuotaBalance(quota);
	const quotaFailed = usable && !quotaLoading && Boolean(quota && balance === null && !quota.requiresLogin);
	const quotaText = !usable ? "登录后查看" : quotaLoading ? "正在查询…" : (balance ?? quota?.reason ?? "积分暂不可用");
	const notice = error || (usable ? account.profile.reason : "");
	const placeholder = error ? "暂不可用" : usable ? "暂未提供" : "登录后查看";
	const studentId = usable ? (account.profile.studentId ?? placeholder) : placeholder;
	const name = usable ? (account.profile.name ?? placeholder) : placeholder;
	return (
		<div ref={scrollRef} className="settings-content account-content">
			<section className="account-section" aria-label="CSTOA 账号">
				<header className="account-section-head">
					<h2 className="cjk">CSTOA 账号</h2>
				</header>
				{loading ? (
					<output className="settings-note">正在读取账号信息…</output>
				) : (
					<>
						<dl className="settings-flat-list account-fields">
							<div className="settings-flat-row account-field">
								<dt>学号</dt>
								<dd
									className="account-value-mono"
									data-muted={!usable || !account.profile.studentId || undefined}
									title={studentId}
								>
									{studentId}
								</dd>
							</div>
							<div className="settings-flat-row account-field">
								<dt>姓名</dt>
								<dd data-muted={!usable || !account.profile.name || undefined} title={name}>
									{name}
								</dd>
							</div>
							<div className="settings-flat-row account-field">
								<dt>剩余积分</dt>
								<dd
									className="account-quota"
									data-muted={!usable || (balance === null && !quotaFailed) || undefined}
									aria-live="polite"
								>
									<span title={quotaText} style={quotaFailed ? { color: "var(--status-danger)" } : undefined}>
										{quotaText}
									</span>
									{quotaFailed && !notice && (
										<button
											type="button"
											className="context-more"
											aria-disabled={quotaLoading || undefined}
											onClick={() => {
												if (quotaLoading) return;
												retryQuota();
											}}
										>
											<span className="cjk">重试</span>
										</button>
									)}
								</dd>
							</div>
						</dl>
						{notice || account?.requiresLogin ? (
							<div className="account-notice">
								{notice ? (
									<>
										<p className="message-error" role="alert">
											{notice}
										</p>
										<button
											type="button"
											className="tier-1-btn-outline"
											aria-disabled={working || undefined}
											onClick={() => {
												if (working) return;
												onRetry();
												if (quotaFailed && !quotaLoading) retryQuota();
											}}
										>
											<span className="cjk">重试</span>
										</button>
									</>
								) : (
									<output className="settings-note account-warning">登录已失效</output>
								)}
							</div>
						) : null}
					</>
				)}
			</section>
			<div className="account-actions">
				<Link className="tier-1-btn-outline" to={loginPath("cstoa", "oauth", "/account")}>
					<ScanQrCode size={16} aria-hidden="true" />
					<span className="cjk">{account?.signedIn ? "重新扫码登录" : "扫码登录"}</span>
				</Link>
				<Link className="tier-1-btn-outline" to={loginPath("cstoa", "api_key", "/account")}>
					<KeyRound size={16} aria-hidden="true" />
					<span className="cjk">API Key 登录</span>
				</Link>
				{account?.signedIn ? (
					<button
						type="button"
						className="tier-1-btn-danger"
						aria-disabled={working || undefined}
						onClick={() => {
							if (working) return;
							setConfirmingLogout(true);
						}}
					>
						<LogOut size={16} aria-hidden="true" />
						<span className="cjk">{working ? "正在退出…" : "退出 CSTOA"}</span>
					</button>
				) : null}
			</div>
			{confirmingLogout && (
				<LogoutConfirmDialog
					busy={working}
					onCancel={() => {
						if (!working) setConfirmingLogout(false);
					}}
					onConfirm={onLogout}
				/>
			)}
		</div>
	);
}
