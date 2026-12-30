import { ExternalLink, Eye, EyeOff, LoaderCircle } from "lucide-react";
import { useEffect, useState } from "react";
import { ApiFailure, apiJson, sessionPath } from "../data/api";
import { type BitLockerSnapshot, normalizeRecoveryPassword, type PendingBitLocker } from "../data/bitlocker-state";
import { IconSwap } from "../shell/icon-swap";
import { conversionLabel, lockLabel } from "./special-tool-data";

/** 按 6 位一组自动插入连字符，退格清理尾随连字符并拒绝非数字非连字符输入。 */
function formatRecoveryPasswordInput(prev: string, nextRaw: string): { value: string; error: string } {
	const trimmed = nextRaw.trim();
	if (/^\d{48}$/.test(trimmed)) {
		return { value: normalizeRecoveryPassword(trimmed), error: "" };
	}
	if (/[^0-9-]/.test(trimmed)) {
		return { value: prev, error: "仅允许输入数字与连字符。" };
	}
	if (trimmed.length < prev.length) {
		const digits = trimmed.replace(/-/g, "").slice(0, 48);
		return { value: digits.replace(/(\d{6})(?=\d)/g, "$1-"), error: "" };
	}
	if (trimmed === `${prev}-`) {
		const digits = prev.replace(/-/g, "");
		if (digits.length > 0 && digits.length < 48 && digits.length % 6 === 0) {
			return { value: trimmed, error: "" };
		}
		return { value: prev, error: "" };
	}
	const digits = trimmed.replace(/-/g, "").slice(0, 48);
	return { value: digits.replace(/(\d{6})(?=\d)/g, "$1-"), error: "" };
}

export function BitLockerInput({ id, request, onDone }: { id: string; request: PendingBitLocker; onDone: () => void }) {
	const [password, setPassword] = useState("");
	const [show, setShow] = useState(false);
	const [busy, setBusy] = useState(false);
	const [uncertain, setUncertain] = useState(false);
	const [error, setError] = useState("");
	const [now, setNow] = useState(() => Date.now());
	useEffect(() => {
		let timer: number | null = null;
		const stop = () => {
			if (timer !== null) {
				window.clearInterval(timer);
				timer = null;
			}
		};
		const start = () => {
			const tick = Date.now();
			setNow(tick);
			if (tick >= request.expiresAt || document.hidden) return;
			if (timer === null) {
				timer = window.setInterval(() => {
					const next = Date.now();
					setNow(next);
					if (next >= request.expiresAt) stop();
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
	}, [request.expiresAt]);
	const seconds = Math.max(0, Math.ceil((request.expiresAt - now) / 1000));
	useEffect(() => {
		if (!seconds) {
			setPassword("");
			setShow(false);
			setError("");
		}
	}, [seconds]);
	async function reconcile() {
		setBusy(true);
		try {
			const snapshot = await apiJson<BitLockerSnapshot>(sessionPath(id, "/bitlocker"));
			if (!snapshot.requests.some((r) => r.requestId === request.requestId)) {
				onDone();
				return;
			}
			setUncertain(false);
			setBusy(false);
			setError("请求仍待处理，请重新输入或取消。");
		} catch {
			setUncertain(true);
			setBusy(false);
			setError("连接尚未恢复。重新同步后可继续操作。");
		}
	}
	async function submit(cancel = false) {
		if (busy || uncertain || !seconds) return;
		const normalized = normalizeRecoveryPassword(password);
		if (!cancel && request.kind === "password" && !/^\d{6}(?:-\d{6}){7}$/.test(normalized)) {
			setError("请输入八组六位数字，用连字符分隔。");
			return;
		}
		setBusy(true);
		setError("");
		const answer = cancel
			? { cancel: true }
			: request.kind === "password"
				? { password: normalized }
				: { confirm: true };
		// 始终强制回到掩码态；取消立即清空，非 400 字段错或成功时清空，400 字段错保留原输入供就地修正。
		setShow(false);
		if (cancel) setPassword("");
		try {
			await apiJson(sessionPath(id, `/bitlocker/${request.requestId}`), { method: "POST", body: answer });
			setPassword("");
			onDone();
		} catch (cause) {
			if (!cancel && cause instanceof ApiFailure && cause.status === 400) {
				setBusy(false);
				setShow(false);
				setError(cause.message);
				requestAnimationFrame(() => {
					document.getElementById(`key-${request.requestId}`)?.focus({ preventScroll: true });
				});
			} else {
				setPassword("");
				setShow(false);
				setUncertain(true);
				await reconcile();
			}
		}
	}
	return (
		<form
			className="special-tool-input"
			onSubmit={(e) => {
				e.preventDefault();
				void submit();
			}}
		>
			{request.kind === "decrypt" ? (
				<>
					<p className="special-tool-impact">将解除加密保护，完成后移除保护器。</p>
					<div className="special-tool-targets">
						{request.targets.map((target) => (
							<div className="special-tool-target" key={target.volumeId}>
								<strong>{target.drive ?? "无盘符"}</strong>
								<div>
									<span>{conversionLabel(target.conversionStatus)}</span>
									<small>{lockLabel(target.lockStatus)}</small>
									{(target.conversionStatus === 2 || target.conversionStatus === 4) && (
										<small>将转为解密</small>
									)}
								</div>
							</div>
						))}
					</div>
					<div className="special-tool-notes">
						<small>仅处理清单内目标。</small>
						<small>部分失败不自动回滚。</small>
					</div>
				</>
			) : request.kind === "parameter" ? (
				<p>
					将使用工具参数中的恢复密码。凭据可能已进入模型上下文并发送给提供商，原用户消息也可能留在本地草稿或收件箱。确认后只解锁，不关闭加密。
				</p>
			) : (
				<div className="special-tool-input-group">
					<label htmlFor={`key-${request.requestId}`}>恢复密码（48 位）</label>
					<div
						className="special-tool-password"
						data-invalid={error ? "true" : undefined}
						data-disabled={busy || uncertain || !seconds ? "true" : undefined}
					>
						<input
							id={`key-${request.requestId}`}
							type={show ? "text" : "password"}
							autoComplete="off"
							spellCheck={false}
							maxLength={55}
							placeholder="输入 48 位数字恢复密码（自动添加连字符）"
							value={password}
							disabled={busy || uncertain || !seconds}
							aria-invalid={!!error}
							aria-describedby={error ? `error-${request.requestId}` : undefined}
							onCopy={(e) => e.preventDefault()}
							onCut={(e) => e.preventDefault()}
							onPaste={(e) => {
								const pasted = e.clipboardData?.getData("text");
								if (!pasted) return;
								e.preventDefault();
								const input = e.currentTarget;
								const start = input.selectionStart ?? password.length;
								const end = input.selectionEnd ?? password.length;
								const merged = `${password.slice(0, start)}${pasted.trim()}${password.slice(end)}`;
								if (/[^0-9-]/.test(merged.trim())) {
									setError("仅允许输入数字与连字符。");
									return;
								}
								if (merged.replace(/-/g, "").length > 48) {
									setError("恢复密码为 48 位数字，超出长度限制。");
									return;
								}
								const formatted = formatRecoveryPasswordInput(password, merged);
								setPassword(formatted.value);
								setError(formatted.error);
							}}
							onChange={(e) => {
								const formatted = formatRecoveryPasswordInput(password, e.target.value);
								setPassword(formatted.value);
								setError(formatted.error);
							}}
						/>
						<button
							type="button"
							className="btn-icon xs-24 special-tool-password-eye"
							disabled={busy || uncertain || !seconds}
							aria-label={show ? "隐藏恢复密码" : "显示恢复密码"}
							aria-pressed={show}
							onClick={() => setShow(!show)}
						>
							<IconSwap
								active={show}
								size={16}
								idle={<EyeOff size={16} aria-hidden="true" />}
								swapped={<Eye size={16} aria-hidden="true" />}
							/>
						</button>
					</div>
				</div>
			)}
			{error && (
				<p id={`error-${request.requestId}`} className="special-tool-action-error" role="alert">
					{error}
				</p>
			)}
			{uncertain && (
				<button
					type="button"
					className="special-tool-link"
					aria-disabled={busy || undefined}
					onClick={() => {
						if (busy) return;
						void reconcile();
					}}
				>
					重新同步
				</button>
			)}
			<div className="special-tool-actions">
				<button
					type="button"
					className="tier-1-btn-outline cjk"
					disabled={uncertain || !seconds}
					aria-disabled={busy || undefined}
					onClick={() => {
						if (busy) return;
						void submit(true);
					}}
				>
					取消
				</button>
				<button
					type="submit"
					className={request.kind === "decrypt" ? "tier-1-btn-danger solid-danger cjk" : "tier-1-btn-primary cjk"}
					disabled={uncertain || !seconds}
					aria-disabled={busy || undefined}
				>
					{busy && <LoaderCircle size={14} className="icon-spin" aria-hidden="true" />}
					{busy
						? request.kind === "decrypt"
							? "解密中…"
							: "解锁中…"
						: request.kind === "decrypt"
							? "确认关闭加密"
							: request.kind === "parameter"
								? "确认解锁"
								: "解锁"}
				</button>
				<small
					className={!seconds ? "special-tool-expired-tag" : undefined}
					data-expiring={seconds > 0 && seconds <= 30 ? "true" : undefined}
				>
					{seconds
						? `剩余 ${Math.floor(seconds / 60)
								.toString()
								.padStart(2, "0")}:${(seconds % 60).toString().padStart(2, "0")}`
						: "请求已过期"}
				</small>
			</div>
			{request.kind === "password" && (
				<a
					className="special-tool-link special-tool-recovery"
					href="https://aka.ms/myrecoverykey"
					target="_blank"
					rel="noreferrer"
				>
					查找恢复密钥 <ExternalLink size={12} aria-hidden="true" />
				</a>
			)}
		</form>
	);
}
