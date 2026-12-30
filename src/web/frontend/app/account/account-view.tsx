import { KeyRound, LogOut, ScanQrCode } from "lucide-react";
import { useRef } from "react";
import { Link } from "react-router";
import "../settings/settings.css";
import { loginPath } from "../auth/providers";
import { formatQuotaBalance } from "../composer/quota-format";
import { useProviderQuota } from "../composer/use-quota";
import type { AccountStatus } from "../data/api";
import { useSmoothWheel } from "../shell/smooth-wheel";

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
	onLogout: () => void;
}) {
	const scrollRef = useRef<HTMLDivElement>(null);
	useSmoothWheel(scrollRef);
	const usable = !!account?.signedIn && !account.requiresLogin;
	const { quota, loading: quotaLoading, retry: retryQuota } = useProviderQuota("cstoa", usable);
	const balance = formatQuotaBalance(quota);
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
									data-muted={!usable || balance === null || undefined}
									aria-live="polite"
								>
									<span title={quotaText}>{quotaText}</span>
									{usable && quota && balance === null && !quota.requiresLogin && (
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
							onLogout();
						}}
					>
						<LogOut size={16} aria-hidden="true" />
						<span className="cjk">{working ? "正在退出…" : "退出 CSTOA"}</span>
					</button>
				) : null}
			</div>
		</div>
	);
}
