import { PanelLeft } from "lucide-react";
import { createContext, type ReactNode, type RefObject, useContext, useMemo } from "react";
import type { AiRenameTarget } from "./session-ai-rename";
import { ActionTooltip } from "./tooltip-group";

export type AiRenameReveal = { title: string; key: number };

export type WorkspaceShellState = {
	collapsed: boolean;
	overlay: boolean;
	appActive: boolean;
	lastWorkspacePath: string;
	expandSidebar: () => void;
	expandButtonRef: RefObject<HTMLButtonElement | null>;
	runAiRename: (targets: readonly AiRenameTarget[]) => void;
	aiRenamingIds: ReadonlySet<string>;
	aiRenameReveals: ReadonlyMap<string, AiRenameReveal>;
	clearAiRenameReveal: (sessionId: string) => void;
	aiRenameOptimisticTitles: ReadonlyMap<string, string>;
};

export type WorkspaceShellMeta = Omit<WorkspaceShellState, "collapsed">;

const WorkspaceShellContext = createContext<WorkspaceShellMeta | null>(null);
const SidebarCollapsedContext = createContext(false);

export function WorkspaceShellProvider({ value, children }: { value: WorkspaceShellState; children: ReactNode }) {
	const meta = useMemo<WorkspaceShellMeta>(
		() => ({
			overlay: value.overlay,
			appActive: value.appActive,
			lastWorkspacePath: value.lastWorkspacePath,
			expandSidebar: value.expandSidebar,
			expandButtonRef: value.expandButtonRef,
			runAiRename: value.runAiRename,
			aiRenamingIds: value.aiRenamingIds,
			aiRenameReveals: value.aiRenameReveals,
			clearAiRenameReveal: value.clearAiRenameReveal,
			aiRenameOptimisticTitles: value.aiRenameOptimisticTitles,
		}),
		[
			value.overlay,
			value.appActive,
			value.lastWorkspacePath,
			value.expandSidebar,
			value.expandButtonRef,
			value.runAiRename,
			value.aiRenamingIds,
			value.aiRenameReveals,
			value.clearAiRenameReveal,
			value.aiRenameOptimisticTitles,
		],
	);
	return (
		<WorkspaceShellContext value={meta}>
			<SidebarCollapsedContext value={value.collapsed}>{children}</SidebarCollapsedContext>
		</WorkspaceShellContext>
	);
}

export function useWorkspaceShell(): WorkspaceShellMeta | null {
	return useContext(WorkspaceShellContext);
}

/**
 * Web 收起态非主页页头内联展开按钮 + 1×14px 竖分隔线（对齐 cst-pilot-web.pen `MKlBE`）。
 * 网页端折叠态仅保留展开侧栏按钮，不在顶栏承载新建对话。
 */
export function SidebarHeaderToggle() {
	const shell = useWorkspaceShell();
	const collapsed = useContext(SidebarCollapsedContext);
	if (!shell || !collapsed) return null;
	return (
		<span className="header-sidebar-toggle">
			<ActionTooltip label="展开侧栏" placement="bottom">
				<button
					ref={shell.expandButtonRef}
					type="button"
					className="btn-icon sm-28 sidebar-restore-inline"
					aria-label="展开侧栏"
					onClick={shell.expandSidebar}
				>
					<PanelLeft size={16} aria-hidden="true" />
				</button>
			</ActionTooltip>
			<span className="header-divider" aria-hidden="true" />
		</span>
	);
}
