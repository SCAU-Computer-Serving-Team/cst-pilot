import { ArrowLeft, CircleUserRound } from "lucide-react";
import { useEffect } from "react";
import { useNavigate } from "react-router";
import { AccountView } from "../account/account-view";
import { useAccount } from "../account/use-account";
import { hasActiveBlockingModal, hasActiveBlockingPopover } from "../shell/input-shortcuts";
import { hasOpenDismissiblePanel } from "../shell/panel-dismiss";
import { ActionTooltip } from "../shell/tooltip-group";
import { SidebarHeaderToggle, useWorkspaceShell } from "../shell/workspace-shell-context";

export default function Account() {
	const state = useAccount();
	const navigate = useNavigate();
	const shell = useWorkspaceShell();
	useEffect(() => {
		void state.refresh();
	}, [state.refresh]);
	useEffect(() => {
		if (shell?.appActive || shell?.overlay) return;
		const onEscape = (event: KeyboardEvent) => {
			if (
				event.key !== "Escape" ||
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229 ||
				event.altKey ||
				event.ctrlKey ||
				event.metaKey ||
				event.shiftKey ||
				event.repeat ||
				hasOpenDismissiblePanel() ||
				hasActiveBlockingModal(document) ||
				hasActiveBlockingPopover(document) ||
				document.querySelector(
					'.palette-scrim, .standby-scrim, [role="dialog"], [role="alertdialog"], [role="menu"]',
				)
			) {
				return;
			}
			event.preventDefault();
			void navigate(shell?.lastWorkspacePath ?? "/", { viewTransition: true });
		};
		window.addEventListener("keydown", onEscape, true);
		return () => window.removeEventListener("keydown", onEscape, true);
	}, [navigate, shell?.appActive, shell?.lastWorkspacePath, shell?.overlay]);
	return (
		<main className="chat-main settings-main">
			<header className="chat-header settings-header subpage-header">
				<div className="subpage-header-left">
					<SidebarHeaderToggle />
					<ActionTooltip label="返回" placement="bottom">
						<button
							type="button"
							className="btn-icon sm-28 subpage-back-btn"
							aria-label="返回工作台"
							onClick={() => void navigate(shell?.lastWorkspacePath ?? "/", { viewTransition: true })}
						>
							<ArrowLeft size={16} aria-hidden="true" />
						</button>
					</ActionTooltip>
				</div>
				<div className="subpage-header-center">
					<div className="subpage-header-title">
						<CircleUserRound size={16} aria-hidden="true" />
						<h1>账号信息</h1>
					</div>
				</div>
				<div className="subpage-header-right" aria-hidden="true" />
			</header>
			<AccountView {...state} onRetry={() => void state.refresh(true)} onLogout={() => void state.logout()} />
		</main>
	);
}
