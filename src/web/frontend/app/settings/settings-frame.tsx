import { ArrowLeft, CircleCheck, TriangleAlert } from "lucide-react";
import {
	type ComponentProps,
	createContext,
	type FocusEvent as ReactFocusEvent,
	type MouseEvent as ReactMouseEvent,
	type ReactNode,
	useContext,
	useEffect,
	useRef,
	useState,
} from "react";
import { Link, useLocation, useNavigate } from "react-router";
import { useGlobalEvents } from "../data/web-state";
import { hasActiveBlockingModal, hasActiveBlockingPopover } from "../shell/input-shortcuts";
import { Notification } from "../shell/notification";
import { hasOpenDismissiblePanel } from "../shell/panel-dismiss";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { loadSetting, settingReady } from "./settings-resource-cache";

const Feedback = createContext<(message?: string, kind?: "success" | "warning") => void>(() => {});
export const useSettingsFeedback = () => useContext(Feedback);

const SETTINGS_ROUTE_STOP_SELECTOR =
	'[tabindex="0"]:not(:disabled), button:not(:disabled):not([tabindex="-1"]), a[href]:not([tabindex="-1"]), input:not(:disabled):not([tabindex="-1"])';
const NON_TEXT_INPUT_TYPES = new Set(["checkbox", "radio", "button", "submit", "reset", "range", "color", "file"]);

export function isEditableSettingsInput(el: Element | null | undefined): el is HTMLInputElement {
	return el instanceof HTMLInputElement && !NON_TEXT_INPUT_TYPES.has(el.type);
}

/** 方向键落到设置控件时标记键盘进入态；输入框同步进入键盘选中态。 */
export function focusSettingsStop(el: HTMLElement | null | undefined): void {
	if (!el) return;
	if (isEditableSettingsInput(el)) {
		el.dataset.kbdNav = "true";
	} else {
		el.dataset.kbdFocusEntry = "true";
	}
	el.focus();
}

export function enterSettingsInputEditMode(el: HTMLInputElement): void {
	delete el.dataset.kbdNav;
	el.focus();
	try {
		const end = el.value.length;
		el.setSelectionRange(end, end);
	} catch {
		/* number / email 等不支持 setSelectionRange 的输入类型保持原生光标。 */
	}
}

export function querySettingsRouteStops(routeEl: ParentNode | null | undefined): HTMLElement[] {
	if (!routeEl) return [];
	return [...routeEl.querySelectorAll<HTMLElement>(SETTINGS_ROUTE_STOP_SELECTOR)].filter(
		(el) =>
			!el.hidden &&
			!el.closest("[hidden], [inert], [aria-hidden='true']") &&
			!el.parentElement?.closest('[role="option"]'),
	);
}

function resourceForSettingsRoute(path: string): string | undefined {
	if (path === "/settings/general") return "/api/settings";
	if (path === "/settings/models") return "/api/models";
	if (path === "/settings/tools") return "/api/settings/web-search";
	if (path === "/settings/capture" || path === "/settings/shortcuts") return "/api/settings/capture";
	if (path === "/settings" || path === "/settings/add" || path === "/settings/provider" || path === "/settings/custom")
		return "/api/auth";
	return undefined;
}
export function SettingsLink({ to, onClick, ...props }: ComponentProps<typeof Link>) {
	const { pathname } = useLocation();
	const navigate = useNavigate();
	const waiting = useRef(false);
	return (
		<Link
			{...props}
			to={to}
			viewTransition
			prefetch={props.prefetch ?? "intent"}
			onClick={(event) => {
				onClick?.(event);
				if (
					event.defaultPrevented ||
					event.button !== 0 ||
					event.metaKey ||
					event.ctrlKey ||
					event.shiftKey ||
					event.altKey ||
					typeof to !== "string"
				)
					return;
				const target = to.split("?")[0];
				const resource = resourceForSettingsRoute(target);
				if (resource && !settingReady(resource)) {
					event.preventDefault();
					if (waiting.current) return;
					waiting.current = true;
					void loadSetting(resource)
						.then(() => {
							if (window.location.pathname !== pathname) return;
							void navigate(to, { viewTransition: true });
						})
						.catch(() => {
							if (window.location.pathname === pathname) void navigate(to);
						})
						.finally(() => {
							waiting.current = false;
						});
					return;
				}
			}}
		/>
	);
}

export function SettingsFeedback({ children }: { children: ReactNode }) {
	const [notice, setNotice] = useState<{ message: string; revision: number; kind: "success" | "warning" } | null>(
		null,
	);
	useGlobalEvents((name, raw) => {
		if (name !== "state") return;
		try {
			const event = JSON.parse(raw?.data ?? "null");
			if (event?.type === "models_changed" && typeof event.warning === "string")
				setNotice((previous) => ({
					message: event.warning,
					kind: "warning",
					revision: (previous?.revision ?? 0) + 1,
				}));
		} catch {
			/* 重连后由设置页统一重读。 */
		}
	});
	return (
		<Feedback
			value={(message = "已自动保存", kind = "success") =>
				setNotice((previous) => ({ message, kind, revision: (previous?.revision ?? 0) + 1 }))
			}
		>
			{children}
			{notice && (
				<Notification
					lifetimeKey={notice.revision}
					className="settings-notification"
					label={notice.message}
					kind={notice.kind}
					duration={2600}
					onDismiss={() => setNotice(null)}
				>
					{notice.kind === "warning" ? (
						<TriangleAlert size={16} aria-hidden="true" />
					) : (
						<CircleCheck size={16} aria-hidden="true" />
					)}
					<span className="notification-message">{notice.message}</span>
				</Notification>
			)}
		</Feedback>
	);
}

export function SettingsHeading({
	title,
	status,
	description,
	action,
	back = false,
	blockEscape = false,
}: {
	title: string;
	status?: ReactNode;
	description?: string;
	action?: ReactNode;
	back?: boolean;
	blockEscape?: boolean;
}) {
	const navigate = useNavigate();
	const shell = useWorkspaceShell();
	useEffect(() => {
		if (!back || blockEscape || shell?.appActive || shell?.overlay) return;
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
			)
				return;
			const active = document.activeElement as HTMLElement | null;
			const isBrowseInput = active instanceof HTMLInputElement && active.dataset.kbdNav === "true";
			if (active instanceof HTMLInputElement && !isBrowseInput) return;
			event.preventDefault();
			if (isBrowseInput) event.stopPropagation();
			void navigate("/settings", { viewTransition: true });
		};
		window.addEventListener("keydown", onEscape, true);
		return () => window.removeEventListener("keydown", onEscape, true);
	}, [back, blockEscape, navigate, shell?.appActive, shell?.overlay]);
	return (
		<div className="settings-subpage-head">
			{back && (
				<SettingsLink to="/settings" className="settings-back">
					<ArrowLeft size={14} aria-hidden="true" />
					提供商
				</SettingsLink>
			)}
			<div className="settings-page-heading">
				<div className="settings-page-title-group">
					<div className="settings-page-title-row">
						<h2>{title}</h2>
						{status}
					</div>
					{description && <p>{description}</p>}
				</div>
				{action}
			</div>
		</div>
	);
}

export function SettingsSection({
	title,
	summary,
	action,
	children,
}: {
	title: string;
	summary?: ReactNode;
	action?: ReactNode;
	children: ReactNode;
}) {
	return (
		<section className="settings-section">
			<header>
				<div className="settings-section-title-row">
					<h3>{title}</h3>
					{summary !== undefined && summary !== null && <span className="settings-section-count">{summary}</span>}
				</div>
				{action}
			</header>
			{children}
		</section>
	);
}

export function SettingsSwitch({
	label,
	checked,
	disabled,
	busy,
	buttonRef,
	onFocus,
	onBlur,
	onChange,
}: {
	label: string;
	checked: boolean;
	disabled?: boolean;
	busy?: boolean;
	buttonRef?: (node: HTMLButtonElement | null) => void;
	onFocus?: (event: ReactFocusEvent<HTMLButtonElement>) => void;
	onBlur?: (event: ReactFocusEvent<HTMLButtonElement>) => void;
	onChange: (next: boolean, event: ReactMouseEvent<HTMLButtonElement>) => void;
}) {
	return (
		<button
			ref={buttonRef}
			type="button"
			role="switch"
			aria-label={label}
			aria-checked={checked}
			aria-disabled={disabled || busy || undefined}
			disabled={disabled}
			className="settings-switch"
			onFocus={onFocus}
			onBlur={onBlur}
			onClick={(event) => {
				if (disabled || busy) return;
				onChange(!checked, event);
			}}
		>
			<span className="settings-switch-thumb" aria-hidden="true" />
		</button>
	);
}

export function SettingsLoadState({
	loading,
	error,
	onRetry,
}: {
	loading: boolean;
	error: string;
	onRetry: () => void;
}) {
	return (
		<>
			{loading && <output className="settings-empty">正在加载…</output>}
			{error && (
				<div className="settings-load-error" role="alert">
					<span>{error}</span>
					<button type="button" className="tier-1-btn-outline" onClick={onRetry}>
						重试
					</button>
				</div>
			)}
		</>
	);
}
