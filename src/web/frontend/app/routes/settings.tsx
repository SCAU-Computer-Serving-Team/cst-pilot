import "../settings/settings.css";
import { Settings as SettingsIcon } from "lucide-react";
import { type KeyboardEvent as ReactKeyboardEvent, useCallback, useEffect, useRef, useState } from "react";
import { Outlet, useLocation, useNavigate } from "react-router";
import { useGlobalEvents } from "../data/web-state";
import {
	enterSettingsInputEditMode,
	focusSettingsStop,
	isEditableSettingsInput,
	querySettingsRouteStops,
	SettingsFeedback,
	SettingsLink,
} from "../settings/settings-frame";
import { invalidateSetting, preloadSettings, settingsPaths } from "../settings/settings-resource-cache";
import { hasActiveBlockingModal, hasActiveBlockingPopover } from "../shell/input-shortcuts";
import { usePointerMutex } from "../shell/kbd-focus";
import { resolveToolbarNavKey } from "../shell/keyboard-navigation";
import { hasOpenDismissiblePanel } from "../shell/panel-dismiss";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { SidebarHeaderToggle, useWorkspaceShell } from "../shell/workspace-shell-context";

const tabs = [
	{ to: "/settings/general", label: "常规" },
	{ to: "/settings", label: "提供商" },
	{ to: "/settings/models", label: "模型偏好" },
	{ to: "/settings/tools", label: "工具配置" },
	{ to: "/settings/capture", label: "截图设置" },
	{ to: "/settings/shortcuts", label: "快捷键" },
];
const ROW_SIBLING_CONTAINER_SELECTOR =
	".settings-flat-row, .settings-custom-field, .settings-custom-table-row, .settings-section-actions, .settings-custom-actions, .settings-danger-zone, .settings-custom-remove";

export default function Settings() {
	const { pathname } = useLocation();
	const navigate = useNavigate();
	const shell = useWorkspaceShell();
	const cleanPath = pathname.length > 1 ? pathname.replace(/\/+$/, "") : pathname;
	const isSubpage = ["/settings/add", "/settings/provider", "/settings/custom"].includes(cleanPath);
	const activePath = isSubpage ? "/settings" : cleanPath;
	const index = tabs.findIndex((tab) => tab.to === activePath);
	const tabStopIdx = index >= 0 ? index : 1;
	const [navigation, setNavigation] = useState({ pathname, index, direction: 0 });
	if (navigation.pathname !== pathname) {
		setNavigation({
			pathname,
			index,
			direction: index < 0 || navigation.index < 0 ? 0 : Math.sign(index - navigation.index),
		});
	}
	const scrollRef = useRef<HTMLDivElement>(null);
	useSmoothWheel(scrollRef);
	const navRef = useRef<HTMLElement>(null);
	const pagesRef = useRef<HTMLDivElement>(null);
	const routeRef = useRef<HTMLDivElement>(null);
	const pendingNavTargetRef = useRef<string | null>(null);
	const pendingEnterContentRef = useRef(false);
	const [navKbdActive, setNavKbdActive] = useState(false);
	const clearNavKbd = useCallback(() => setNavKbdActive(false), []);
	usePointerMutex(navKbdActive, clearNavKbd);

	const focusFirstRouteStop = useCallback(() => {
		const first =
			querySettingsRouteStops(routeRef.current)[0] ??
			routeRef.current?.querySelector<HTMLElement>(".settings-shortcuts-pane");
		if (!first) return false;
		setNavKbdActive(false);
		focusSettingsStop(first);
		return true;
	}, []);

	useEffect(() => {
		if (pendingNavTargetRef.current === activePath) {
			pendingNavTargetRef.current = null;
			if (pendingEnterContentRef.current) {
				pendingEnterContentRef.current = false;
				focusFirstRouteStop();
			}
		}
	}, [activePath, focusFirstRouteStop]);

	function handleNavKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
		if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
		const links = [...(navRef.current?.querySelectorAll<HTMLElement>(".settings-nav-link") ?? [])];
		if (!links.length) return;
		const currentIdx = Math.max(0, links.indexOf(document.activeElement as HTMLElement));
		if (event.key === "ArrowDown" && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
			if (pendingNavTargetRef.current && pendingNavTargetRef.current !== activePath) {
				event.preventDefault();
				pendingEnterContentRef.current = true;
				setNavKbdActive(false);
				return;
			}
			if (focusFirstRouteStop()) {
				event.preventDefault();
			}
			return;
		}
		const nextIdx = resolveToolbarNavKey(
			{
				key: event.key,
				defaultPrevented: event.defaultPrevented,
				isComposing: event.nativeEvent.isComposing,
				keyCode: event.keyCode,
				ctrlKey: event.ctrlKey,
				metaKey: event.metaKey,
				altKey: event.altKey,
				shiftKey: event.shiftKey,
			},
			currentIdx,
			links.length,
		);
		if (nextIdx !== null) {
			event.preventDefault();
			pendingEnterContentRef.current = false;
			setNavKbdActive(true);
			const targetTab = tabs[nextIdx];
			if (targetTab) {
				links[nextIdx]?.focus();
				if (targetTab.to !== activePath) {
					pendingNavTargetRef.current = targetTab.to;
					void navigate(targetTab.to, { viewTransition: true });
				} else {
					pendingNavTargetRef.current = null;
				}
			}
		}
	}

	useEffect(() => {
		function onRouteKeyDownCapture(event: KeyboardEvent) {
			const routeEl = routeRef.current;
			if (!routeEl || event.isComposing || event.keyCode === 229) return;
			const active = document.activeElement as HTMLElement | null;
			if (!active || !routeEl.contains(active)) return;
			if (active.closest('[role="dialog"], [data-slot="popover"]')) return;
			if (!isEditableSettingsInput(active)) return;

			const isNavSelected = active.dataset.kbdNav === "true";
			const noMods = !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;

			if (!isNavSelected) {
				if (
					event.key === "Escape" &&
					noMods &&
					!event.repeat &&
					!hasOpenDismissiblePanel() &&
					!hasActiveBlockingModal(document) &&
					!hasActiveBlockingPopover(document) &&
					!document.querySelector(".palette-scrim, .standby-scrim")
				) {
					event.preventDefault();
					event.stopPropagation();
					event.stopImmediatePropagation();
					active.dataset.kbdNav = "true";
				}
				return;
			}

			// 表单输入框处于键盘选中态：Enter 进入输入态，方向键继续移动，Esc 放行给页面返回，拦截所有编辑与快捷键改动。
			if (event.key === "Enter" && noMods) {
				event.preventDefault();
				event.stopPropagation();
				event.stopImmediatePropagation();
				if (!event.repeat) enterSettingsInputEditMode(active);
				return;
			}
			const isEditShortcut =
				(event.ctrlKey || event.metaKey) &&
				!event.altKey &&
				["v", "x", "z", "y", "backspace", "delete"].includes(event.key.toLowerCase());
			if (
				isEditShortcut ||
				(!event.ctrlKey &&
					!event.altKey &&
					!event.metaKey &&
					(event.key.length === 1 || event.key === "Backspace" || event.key === "Delete"))
			) {
				event.preventDefault();
				event.stopPropagation();
			}
		}

		function onRouteKeyDown(event: KeyboardEvent) {
			const routeEl = routeRef.current;
			if (
				!routeEl ||
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229 ||
				event.altKey ||
				event.ctrlKey ||
				event.metaKey ||
				event.shiftKey
			) {
				return;
			}
			const isVertical = event.key === "ArrowUp" || event.key === "ArrowDown";
			const isHorizontal = event.key === "ArrowLeft" || event.key === "ArrowRight";
			if (!isVertical && !isHorizontal) return;

			const active = document.activeElement as HTMLElement | null;
			if (!active || !routeEl.contains(active)) return;
			if (active.closest('[role="dialog"], [data-slot="popover"]')) return;
			if (active.tagName === "TEXTAREA" || active.tagName === "SELECT") return;
			if (isEditableSettingsInput(active) && active.dataset.kbdNav !== "true") return;

			const isShortcutsPane = active.classList.contains("settings-shortcuts-pane");
			if (isShortcutsPane) {
				if (event.key !== "ArrowUp") return;
				const scroller = active.closest<HTMLElement>(".settings-scroll");
				if (scroller && scroller.scrollTop > 0) return;
				const currentTab = navRef.current?.querySelector<HTMLElement>(
					'.settings-nav-link.is-current, .settings-nav-link[tabindex="0"]',
				);
				if (currentTab) {
					event.preventDefault();
					setNavKbdActive(true);
					currentTab.focus();
				}
				return;
			}

			const stopEl = active.closest<HTMLElement>('[role="option"]') ?? active;
			if (isHorizontal) {
				const rowContainer = stopEl.closest<HTMLElement>(ROW_SIBLING_CONTAINER_SELECTOR);
				if (!rowContainer) return;
				const rowStops = querySettingsRouteStops(rowContainer);
				const rowIdx = rowStops.indexOf(stopEl);
				if (rowIdx < 0) return;
				const next = event.key === "ArrowLeft" ? rowStops[rowIdx - 1] : rowStops[rowIdx + 1];
				if (next) {
					event.preventDefault();
					focusSettingsStop(next);
				}
				return;
			}

			const focusables = querySettingsRouteStops(routeEl);
			const idx = focusables.indexOf(stopEl);
			if (idx < 0) return;
			if (event.key === "ArrowUp") {
				if (idx === 0) {
					const currentTab = navRef.current?.querySelector<HTMLElement>(
						'.settings-nav-link.is-current, .settings-nav-link[tabindex="0"]',
					);
					if (currentTab) {
						event.preventDefault();
						setNavKbdActive(true);
						currentTab.focus();
					}
				} else {
					event.preventDefault();
					focusSettingsStop(focusables[idx - 1]);
				}
			} else if (idx + 1 < focusables.length) {
				event.preventDefault();
				focusSettingsStop(focusables[idx + 1]);
			}
		}

		function onRoutePointerDownCapture(event: PointerEvent) {
			const routeEl = routeRef.current;
			const target = event.target instanceof Element ? event.target : null;
			if (!routeEl || !target || !routeEl.contains(target)) return;
			if (isEditableSettingsInput(target)) {
				delete target.dataset.kbdNav;
			}
		}

		function onRouteFocusOut(event: FocusEvent) {
			const target = event.target instanceof Element ? event.target : null;
			if (isEditableSettingsInput(target)) {
				delete target.dataset.kbdNav;
			}
		}

		function onRouteBlockBrowseMutation(event: Event) {
			const routeEl = routeRef.current;
			const target = event.target instanceof Element ? event.target : null;
			if (!routeEl || !target || !routeEl.contains(target)) return;
			if (isEditableSettingsInput(target) && target.dataset.kbdNav === "true") {
				event.preventDefault();
			}
		}

		window.addEventListener("keydown", onRouteKeyDownCapture, true);
		window.addEventListener("keydown", onRouteKeyDown);
		window.addEventListener("beforeinput", onRouteBlockBrowseMutation, true);
		window.addEventListener("paste", onRouteBlockBrowseMutation, true);
		window.addEventListener("cut", onRouteBlockBrowseMutation, true);
		window.addEventListener("drop", onRouteBlockBrowseMutation, true);
		window.addEventListener("pointerdown", onRoutePointerDownCapture, true);
		window.addEventListener("focusout", onRouteFocusOut, true);
		return () => {
			window.removeEventListener("keydown", onRouteKeyDownCapture, true);
			window.removeEventListener("keydown", onRouteKeyDown);
			window.removeEventListener("beforeinput", onRouteBlockBrowseMutation, true);
			window.removeEventListener("paste", onRouteBlockBrowseMutation, true);
			window.removeEventListener("cut", onRouteBlockBrowseMutation, true);
			window.removeEventListener("drop", onRouteBlockBrowseMutation, true);
			window.removeEventListener("pointerdown", onRoutePointerDownCapture, true);
			window.removeEventListener("focusout", onRouteFocusOut, true);
		};
	}, []);

	// 顶层设置页在非输入态且无弹层时按 Esc 返回进入设置前的页面（子页由 SettingsHeading 返回 /settings）。
	useEffect(() => {
		if (isSubpage || shell?.appActive || shell?.overlay) return;
		const onTopLevelEscape = (event: KeyboardEvent) => {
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
			const active = document.activeElement as HTMLElement | null;
			const isBrowseInput = isEditableSettingsInput(active) && active.dataset.kbdNav === "true";
			if (isEditableSettingsInput(active) && !isBrowseInput) return;
			event.preventDefault();
			if (isBrowseInput) event.stopPropagation();
			void navigate(shell?.lastWorkspacePath ?? "/", { viewTransition: true });
		};
		window.addEventListener("keydown", onTopLevelEscape, true);
		return () => window.removeEventListener("keydown", onTopLevelEscape, true);
	}, [isSubpage, navigate, shell?.appActive, shell?.lastWorkspacePath, shell?.overlay]);

	useEffect(() => {
		void preloadSettings();
		return () => {
			// TUI 可能在 Web 设置页关闭期间更改共享文件；下次进入重新读取。
			for (const path of settingsPaths) invalidateSetting(path);
		};
	}, []);
	useGlobalEvents((name, raw) => {
		let paths: readonly string[] = settingsPaths;
		if (name === "state") {
			try {
				const type = JSON.parse(raw?.data ?? "null")?.type;
				if (type === "models_changed") paths = ["/api/models", "/api/settings/web-search"];
				else if (type !== "auth_changed" && type !== "settings_changed") return;
			} catch {
				return;
			}
		} else if (name !== "open" && name !== "reset") return;
		for (const path of paths) invalidateSetting(path);
		void preloadSettings(paths);
	});
	return (
		<main
			className="chat-main settings-main settings-workspace"
			data-settings-slide={
				navigation.direction === 0 ? undefined : navigation.direction > 0 ? "forward" : "backward"
			}
		>
			<header className="chat-header settings-header">
				<SidebarHeaderToggle />
				<SettingsIcon size={16} aria-hidden="true" />
				<h1>设置</h1>
			</header>
			<SettingsFeedback>
				<div className="settings-scroll" ref={scrollRef}>
					<div className="settings-content settings-pages" ref={pagesRef}>
						<nav
							ref={navRef}
							className="settings-nav"
							aria-label="设置分类"
							data-kbd-active={navKbdActive ? "true" : undefined}
							onKeyDown={handleNavKeyDown}
							onBlur={(event) => {
								if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
									setNavKbdActive(false);
								}
							}}
						>
							{tabs.map((tab, tabIdx) => {
								const isCurrent = activePath === tab.to;
								return (
									<SettingsLink
										key={tab.to}
										to={tab.to}
										tabIndex={tabIdx === tabStopIdx ? 0 : -1}
										aria-current={isCurrent ? "page" : undefined}
										className={`settings-nav-link${isCurrent ? " is-current" : ""}`}
										prefetch="render"
										onFocus={(event) => {
											if (event.currentTarget.matches(":focus-visible")) setNavKbdActive(true);
										}}
										onClick={(event) => {
											if (event.detail > 0) setNavKbdActive(false);
										}}
									>
										{tab.label}
										{isCurrent && <span className="settings-nav-indicator" aria-hidden="true" />}
									</SettingsLink>
								);
							})}
						</nav>
						<div className="settings-route" key={pathname} ref={routeRef}>
							<Outlet />
						</div>
					</div>
				</div>
			</SettingsFeedback>
		</main>
	);
}
