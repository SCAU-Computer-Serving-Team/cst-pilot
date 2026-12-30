import { ChevronDown, ChevronRight, CircleAlert, Info, KeyRound, WifiOff } from "lucide-react";
import { Link } from "react-router";
import type { TranscriptFormat } from "../conversation/transcript-disclosure";
import { type AutoRetryState, presentError } from "../data/error-presenter";
import { CodeBlock } from "./code-block";
import { Notification } from "./notification";

export function ErrorNotice({
	message,
	onRetry,
	model = false,
	input = false,
	provider = null,
	autoRetry = null,
	nowMs,
	format,
	onDismiss,
}: {
	message: string;
	onRetry?: () => void;
	model?: boolean;
	input?: boolean;
	provider?: string | null;
	autoRetry?: AutoRetryState | null;
	nowMs?: number;
	format?: TranscriptFormat;
	onDismiss?: () => void;
}) {
	const error = presentError(message, { model, input, provider, autoRetry, nowMs });
	const Icon =
		error.kind === "auth"
			? KeyRound
			: error.kind === "connection"
				? WifiOff
				: error.kind === "compaction"
					? Info
					: CircleAlert;
	if (onDismiss)
		return (
			<Notification
				className="error-notification"
				label="操作提示"
				kind={
					error.kind === "compaction"
						? "info"
						: error.kind === "auth" || error.kind === "busy" || error.kind === "connection"
							? "warning"
							: "danger"
				}
				duration={2600}
				onDismiss={onDismiss}
			>
				<Icon size={16} aria-hidden="true" />
				<span className="notification-message">{error.title}</span>
				{error.kind === "auth" ? (
					<Link className="btn-ghost notice-action" to="/settings#accounts">
						重新登录
					</Link>
				) : model ? (
					<Link className="btn-ghost notice-action" to="/settings">
						模型设置
					</Link>
				) : null}
			</Notification>
		);
	if (model) {
		return (
			<div className="assistant-error" data-kind={error.kind} role="alert">
				<div className="assistant-error-head">
					<Icon size={16} className="assistant-error-icon" aria-hidden="true" />
					<p className="assistant-error-message">{error.title}</p>
				</div>
				{error.detail && (
					<details
						className={format ? "assistant-error-details export-disclosure" : "assistant-error-details"}
						open={format === "png" || undefined}
					>
						<summary className="assistant-error-summary">
							<span>详情</span>
							<ChevronDown size={14} aria-hidden="true" />
						</summary>
						<CodeBlock className="assistant-error-raw">{error.detail}</CodeBlock>
					</details>
				)}
			</div>
		);
	}
	return (
		<div className="error-state">
			<section className="error-notice" data-kind={error.kind} role="alert">
				<Icon size={18} aria-hidden="true" />
				<div className="error-notice-body">
					<strong>{error.title}</strong>
					{error.description && <p>{error.description}</p>}
				</div>
				{!format &&
					(error.kind === "auth" ? (
						<Link className="notice-action" to="/settings#accounts">
							重新登录
						</Link>
					) : onRetry ? (
						<button type="button" className="notice-action" onClick={onRetry}>
							{error.kind === "connection" ? "重新连接" : "重试"}
						</button>
					) : model ? (
						<Link className="notice-action" to="/settings">
							模型设置
						</Link>
					) : null)}
			</section>
			<details
				className={format ? "error-details export-disclosure" : "error-details"}
				open={format === "png" || undefined}
			>
				<summary>
					技术详情 <ChevronRight size={14} aria-hidden="true" />
				</summary>
				<CodeBlock>{error.detail}</CodeBlock>
			</details>
		</div>
	);
}
