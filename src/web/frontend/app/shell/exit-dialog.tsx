import { TriangleAlert } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { apiJson } from "../data/api";
import { useMessageOutbox } from "../data/use-message-outbox";
import { useAnimatedDialogClose, useStandbyDialogClose } from "./app-dialogs";
import { useDialogFocusTrap } from "./dialog-focus";
import { ErrorNotice } from "./error-notice";
import { type DialogActionItem, KbdFocusOverlay, useDialogActionNav } from "./kbd-focus";

const EXIT_DIALOG_ACTIONS: readonly DialogActionItem[] = [
	{ id: "cancel", tone: "neutral" },
	{ id: "confirm", tone: "danger" },
];

type Lifecycle = {
	stopping: boolean;
	activeExports?: number;
	activeRunbookRuns?: number;
	activeShells?: number;
	sessions: {
		id: string;
		title?: string;
		running: boolean;
		pendingInboxCount?: number;
		activeRunbookRuns?: number;
	}[];
};

function countUnsentWebDrafts(): number {
	if (typeof sessionStorage === "undefined") return 0;
	const seen = new Set<string>();
	let count = 0;
	try {
		for (let i = 0; i < sessionStorage.length; i++) {
			const key = sessionStorage.key(i);
			if (!key || !key.startsWith("cst-draft:")) continue;
			const base = key.endsWith(":images")
				? key.slice(0, -":images".length)
				: key.endsWith(":id") || key.endsWith(":saved")
					? null
					: key;
			if (!base || seen.has(base)) continue;
			seen.add(base);
			const text = sessionStorage.getItem(base)?.trim() ?? "";
			let hasImages = false;
			const rawImages = sessionStorage.getItem(`${base}:images`);
			if (rawImages) {
				try {
					const parsed: unknown = JSON.parse(rawImages);
					hasImages = Array.isArray(parsed) && parsed.length > 0;
				} catch {
					hasImages = false;
				}
			}
			if (text.length > 0 || hasImages) count++;
		}
	} catch {
		return 0;
	}
	return count;
}

export function ExitDialog({ onClose }: { onClose: () => void }) {
	const dialog = useRef<HTMLDialogElement>(null);
	const cancel = useRef<HTMLButtonElement>(null);
	const [state, setState] = useState<Lifecycle>();
	const [error, setError] = useState("");
	const [busy, setBusy] = useState(false);
	const [exited, setExited] = useState(false);
	const { records: outboxRecords } = useMessageOutbox();
	const unsentDrafts = useMemo(() => countUnsentWebDrafts(), []);
	const { requestClose, closing } = useAnimatedDialogClose(dialog);
	const actionNav = useDialogActionNav(EXIT_DIALOG_ACTIONS, { initialId: "cancel", disabled: exited || closing });
	useDialogFocusTrap(dialog, cancel);
	useStandbyDialogClose(dialog, onClose);
	useEffect(() => {
		const element = dialog.current;
		element?.showModal();
		cancel.current?.focus();
		let active = true;
		apiJson<Lifecycle>("/api/lifecycle")
			.then((value) => {
				if (active) setState(value);
			})
			.catch((cause) => {
				if (active) setError(String(cause));
			});
		return () => {
			active = false;
			if (element?.open) element.close();
			if (document.querySelector(".standby-scrim")) return;
			const target = [
				...document.querySelectorAll<HTMLElement>(
					".sidebar-settings-btn, .sidebar-account-btn, .sidebar-account-trigger, .sidebar-restore-inline, .sidebar-restore",
				),
			].find((candidate) => !candidate.closest("[inert]"));
			target?.focus({ preventScroll: true });
		};
	}, []);
	useEffect(() => {
		if (exited) dialog.current?.focus({ preventScroll: true });
	}, [exited]);
	async function confirm() {
		if (busy || closing) return;
		setBusy(true);
		setError("");
		try {
			await apiJson("/api/lifecycle/exit", { method: "POST", body: { confirm: "stop" } });
			setExited(true);
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "退出未完成");
			setBusy(false);
		}
	}
	const runningSessions = state?.sessions.filter((s) => s.running) ?? [];
	const runningCount = runningSessions.length;
	const pendingInboxCount = state?.sessions.reduce((sum, s) => sum + (s.pendingInboxCount ?? 0), 0) ?? 0;
	const activeExports = state?.activeExports ?? 0;
	const activeRunbookRuns =
		state?.activeRunbookRuns ?? state?.sessions.reduce((sum, s) => sum + (s.activeRunbookRuns ?? 0), 0) ?? 0;
	const activeShells = state?.activeShells ?? 0;
	const unresolvedOutbox = outboxRecords.filter((item) => item.state !== "accepted").length;
	const hasTasks =
		runningCount > 0 ||
		pendingInboxCount > 0 ||
		activeExports > 0 ||
		activeRunbookRuns > 0 ||
		activeShells > 0 ||
		unresolvedOutbox > 0;
	const hasDrafts = unsentDrafts > 0;
	const pendingItems: string[] = [];
	if (runningCount > 0) pendingItems.push(`${runningCount} 个运行中会话`);
	if (activeRunbookRuns > 0) pendingItems.push(`${activeRunbookRuns} 个运行中命令步骤`);
	if (activeShells > 0) pendingItems.push(`${activeShells} 个内置 PowerShell 终端窗口`);
	if (activeExports > 0) pendingItems.push(`${activeExports} 个进行中导出`);
	if (pendingInboxCount + unresolvedOutbox > 0)
		pendingItems.push(`${pendingInboxCount + unresolvedOutbox} 条待投递或未确认消息`);
	if (unsentDrafts > 0) pendingItems.push(`${unsentDrafts} 份未发送草稿`);

	const summaryMessage =
		!state && !hasTasks && !hasDrafts
			? "正在检查未完成任务，也可直接退出。"
			: hasTasks && hasDrafts
				? "有未完成任务和草稿，退出将中断并清空。"
				: hasTasks
					? "有运行中的任务或待投递消息，退出将立即中断。"
					: hasDrafts
						? "有未发送的草稿，退出后将清空。"
						: "退出后当前会话进度仍会保留。";

	return createPortal(
		<dialog
			className="tier-3-dialog exit-dialog"
			data-exited={exited || undefined}
			ref={dialog}
			tabIndex={-1}
			aria-labelledby="exit-title"
			onKeyDown={actionNav.onDialogKeyDown}
			onCancel={(event) => {
				event.preventDefault();
				if (!busy && !closing) requestClose(onClose);
			}}
		>
			<div className="dialog-title-row dialog-title-row--danger">
				<TriangleAlert size={16} aria-hidden="true" />
				<h2 id="exit-title">{exited ? "CST Pilot 已退出" : "退出 CST Pilot？"}</h2>
			</div>
			{exited ? (
				<p className="exit-description">会话已保存。需要时可重新打开 CST Pilot。</p>
			) : (
				<>
					<p>{summaryMessage}</p>
					{pendingItems.length > 0 && (
						<ul className="exit-session-list">
							{pendingItems.map((label) => (
								<li key={label}>{label}</li>
							))}
							{runningSessions.map((s) => (
								<li key={s.id}>{s.title ?? "会话"}</li>
							))}
						</ul>
					)}
					{state && <p className="exit-description">{hasTasks ? "记录保留，任务不自动重放。" : "会话保留。"}</p>}
					{error && <ErrorNotice message={error} />}
					<div
						ref={actionNav.containerRef}
						className="exit-actions kbd-focus-scope kbd-dialog-actions"
						data-kbd-active={actionNav.kbdActive ? "true" : "false"}
					>
						<button
							type="button"
							ref={actionNav.registerButton("cancel", cancel)}
							className="tier-1-btn-outline"
							aria-disabled={busy || closing || undefined}
							onPointerDown={actionNav.onButtonPointerDown}
							onFocus={() => actionNav.onButtonFocus("cancel")}
							onClick={() => {
								if (busy || closing) return;
								requestClose(onClose);
							}}
						>
							继续使用
						</button>
						<button
							type="button"
							ref={actionNav.registerButton("confirm")}
							className="tier-1-btn-danger solid-danger exit-confirm"
							aria-disabled={busy || closing || undefined}
							onPointerDown={actionNav.onButtonPointerDown}
							onFocus={() => actionNav.onButtonFocus("confirm")}
							onClick={() => void confirm()}
						>
							{busy ? "正在退出…" : hasTasks ? "停止任务并退出" : "退出程序"}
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
					</div>
				</>
			)}
		</dialog>,
		document.body,
	);
}
