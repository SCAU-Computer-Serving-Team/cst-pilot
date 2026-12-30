import { Check, ChevronDown } from "lucide-react";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	type ReactNode,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { SettingsSearch } from "../settings/settings-search";
import { KbdFocusOverlay, useKeyboardFocusStyle, usePointerMutex } from "./kbd-focus";
import { usePanelDismiss } from "./panel-dismiss";
import { useSmoothWheel } from "./smooth-wheel";
import { usePresenceExit } from "./use-presence-exit";

export type ModelSelectOption = {
	key: string;
	name: string;
	meta?: string;
	metaWarning?: boolean;
	disabled?: boolean;
};

export function ModelOptionSelect({
	selectedKey,
	options,
	topOption,
	triggerPrimary,
	triggerMeta,
	ariaLabel,
	menuAriaLabel,
	variant = "inline",
	disabled = false,
	loading = false,
	errorNode,
	emptyLabel = "暂未配置可用模型",
	searchable = false,
	searchPlaceholder = "搜索模型",
	searchQuery = "",
	onSearchChange,
	footerHint,
	align = "end",
	menuWidth,
	triggerClassName = "",
	onSelect,
	onVerticalNav,
	triggerRef: externalTriggerRef,
	onTriggerFocus,
	onTriggerBlur,
	triggerProps,
	onMenuOpenChange,
}: {
	selectedKey: string;
	options: readonly ModelSelectOption[];
	topOption?: ModelSelectOption;
	triggerPrimary: ReactNode;
	triggerMeta?: ReactNode;
	ariaLabel: string;
	menuAriaLabel: string;
	variant?: "inline" | "field";
	disabled?: boolean;
	loading?: boolean;
	errorNode?: ReactNode;
	emptyLabel?: string;
	searchable?: boolean;
	searchPlaceholder?: string;
	searchQuery?: string;
	onSearchChange?: (next: string) => void;
	footerHint?: ReactNode;
	align?: "start" | "end";
	menuWidth?: number;
	triggerClassName?: string;
	onSelect: (key: string) => void;
	onVerticalNav?: (dir: -1 | 1) => void;
	triggerRef?: (node: HTMLButtonElement | null) => void;
	onTriggerFocus?: () => void;
	onTriggerBlur?: () => void;
	triggerProps?: Record<string, unknown>;
	onMenuOpenChange?: (open: boolean) => void;
}) {
	const [open, setOpen] = useState(false);
	const presence = usePresenceExit(open);
	const dropdownRef = useRef<HTMLDivElement>(null);
	const triggerBtnRef = useRef<HTMLButtonElement | null>(null);
	const menuRef = useRef<HTMLDivElement | null>(null);
	const listScrollRef = useRef<HTMLDivElement | null>(null);
	const itemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const openedFromKbdRef = useRef(false);
	const [kbdActive, setKbdActive] = useState(false);
	const [focusedId, setFocusedId] = useState<string | null>(null);
	const kbdStyle = useKeyboardFocusStyle();
	const clearKbd = useCallback(() => setKbdActive(false), []);
	usePointerMutex(kbdActive && open, clearKbd);
	useSmoothWheel(listScrollRef, { attachKey: presence.mounted });

	const close = useCallback(
		(restoreFocus = false) => {
			setOpen(false);
			setKbdActive(false);
			setFocusedId(null);
			onSearchChange?.("");
			onMenuOpenChange?.(false);
			if (restoreFocus) {
				requestAnimationFrame(() => {
					triggerBtnRef.current?.focus({ preventScroll: true });
				});
			}
		},
		[onMenuOpenChange, onSearchChange],
	);

	usePanelDismiss(open, () => close(true), dropdownRef, triggerBtnRef);

	useEffect(() => {
		if (!open) return;
		const onPointerDown = (event: PointerEvent) => {
			const target = event.target as Node | null;
			if (!target) return;
			if (dropdownRef.current?.contains(target) || triggerBtnRef.current?.contains(target)) return;
			close(false);
		};
		document.addEventListener("pointerdown", onPointerDown, true);
		return () => document.removeEventListener("pointerdown", onPointerDown, true);
	}, [open, close]);

	const allOptions = topOption ? [topOption, ...options] : [...options];

	useEffect(() => {
		if (!open) {
			openedFromKbdRef.current = false;
			setKbdActive(false);
			setFocusedId(null);
			return;
		}
		const fromKbd = openedFromKbdRef.current;
		const frame = requestAnimationFrame(() => {
			const menu = listScrollRef.current;
			if (!menu) return;
			const selected =
				menu.querySelector<HTMLButtonElement>('button[role="option"][aria-selected="true"]:not(:disabled)') ??
				menu.querySelector<HTMLButtonElement>('button[role="option"]:not(:disabled)');
			const id = selected?.dataset.optionId ?? null;
			setFocusedId(id);
			if (selected) selected.scrollIntoView({ block: "nearest" });
			if (searchable) {
				const searchInput = menuRef.current?.querySelector<HTMLInputElement>("input");
				if (searchInput) {
					searchInput.focus({ preventScroll: true });
					return;
				}
			}
			if (fromKbd && selected) {
				setKbdActive(true);
				selected.focus({ preventScroll: true });
			}
		});
		return () => cancelAnimationFrame(frame);
	}, [open, searchable]);

	function handleMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
		if (event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (event.key === "Escape") {
			event.preventDefault();
			event.stopPropagation();
			close(true);
			return;
		}
		if (event.key === "Tab") {
			close(false);
			return;
		}
		const list = listScrollRef.current;
		if (!list) return;
		const buttons = [...list.querySelectorAll<HTMLButtonElement>('button[role="option"]:not(:disabled)')];
		if (!buttons.length) return;
		const activeEl = document.activeElement;
		const inSearchInput = activeEl instanceof HTMLInputElement;
		const curIdx = buttons.indexOf(activeEl as HTMLButtonElement);
		if (inSearchInput) {
			if (event.key === "ArrowDown") {
				event.preventDefault();
				event.stopPropagation();
				const target = buttons[0];
				if (target) {
					setKbdActive(true);
					setFocusedId(target.dataset.optionId ?? null);
					target.scrollIntoView({ block: "nearest" });
					target.focus({ preventScroll: true });
				}
			}
			return;
		}
		if (event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Home" || event.key === "End") {
			event.preventDefault();
			event.stopPropagation();
			let nextIdx = curIdx;
			if (event.key === "Home") nextIdx = 0;
			else if (event.key === "End") nextIdx = buttons.length - 1;
			else if (event.key === "ArrowDown") nextIdx = curIdx < 0 ? 0 : (curIdx + 1) % buttons.length;
			else nextIdx = curIdx <= 0 ? buttons.length - 1 : curIdx - 1;
			const target = buttons[nextIdx];
			if (target) {
				setKbdActive(true);
				setFocusedId(target.dataset.optionId ?? null);
				target.scrollIntoView({ block: "nearest" });
				target.focus({ preventScroll: true });
			}
		}
	}

	function renderOption(opt: ModelSelectOption) {
		const isSelected = selectedKey === opt.key;
		return (
			<button
				key={opt.key}
				type="button"
				role="option"
				disabled={opt.disabled || !open}
				className="menu-row model-opt-row"
				aria-selected={isSelected}
				data-active={isSelected ? "true" : undefined}
				data-option-id={opt.key}
				ref={(node) => {
					if (node) itemRefs.current.set(opt.key, node);
					else itemRefs.current.delete(opt.key);
				}}
				onMouseMove={() => {
					if (kbdActive) setKbdActive(false);
				}}
				onClick={() => {
					close(true);
					if (!isSelected) onSelect(opt.key);
				}}
			>
				<span className="model-opt-copy">
					<span className="model-opt-name cjk">{opt.name}</span>
					{opt.meta && (
						<span className="model-opt-meta" data-warning={opt.metaWarning || undefined}>
							{opt.meta}
						</span>
					)}
				</span>
				<span className="model-opt-check-slot" aria-hidden="true">
					{isSelected && <Check size={14} className="model-opt-check" />}
				</span>
			</button>
		);
	}

	return (
		<div className="model-opt-select" ref={dropdownRef} data-open={open || presence.mounted ? "true" : undefined}>
			<button
				ref={(node) => {
					triggerBtnRef.current = node;
					externalTriggerRef?.(node);
				}}
				type="button"
				className={`model-opt-trigger model-opt-trigger--${variant} ${triggerClassName}`.trim()}
				aria-haspopup="listbox"
				aria-expanded={open}
				aria-label={ariaLabel}
				disabled={disabled}
				onFocus={onTriggerFocus}
				onBlur={onTriggerBlur}
				{...(triggerProps as Record<string, never>)}
				onKeyDown={(event) => {
					if (open || event.nativeEvent.isComposing || event.keyCode === 229) return;
					if (event.altKey && event.key === "ArrowDown") {
						event.preventDefault();
						event.stopPropagation();
						openedFromKbdRef.current = true;
						setKbdActive(true);
						setFocusedId(selectedKey || allOptions[0]?.key || null);
						setOpen(true);
						onMenuOpenChange?.(true);
						return;
					}
					if (
						onVerticalNav &&
						!event.altKey &&
						!event.ctrlKey &&
						!event.metaKey &&
						!event.shiftKey &&
						(event.key === "ArrowUp" || event.key === "ArrowDown")
					) {
						event.preventDefault();
						event.stopPropagation();
						onVerticalNav(event.key === "ArrowUp" ? -1 : 1);
					}
				}}
				onClick={(event) => {
					if (disabled) return;
					const fromKbd = event.detail === 0;
					if (!open) {
						openedFromKbdRef.current = fromKbd;
						setKbdActive(fromKbd);
						setFocusedId(fromKbd ? selectedKey || allOptions[0]?.key || null : null);
						setOpen(true);
						onMenuOpenChange?.(true);
					} else {
						close(fromKbd);
					}
				}}
			>
				<span className="model-opt-trigger-main">
					<span className="model-opt-trigger-primary cjk">{triggerPrimary}</span>
					{triggerMeta && <span className="model-opt-trigger-meta">{triggerMeta}</span>}
				</span>
				<ChevronDown size={14} className="model-opt-trigger-chev" aria-hidden="true" />
			</button>
			{presence.mounted && (
				<div
					ref={(node) => {
						menuRef.current = node;
						presence.surfaceRef(node);
					}}
					className="tier-2-glass tier-2-menu popover model-opt-menu"
					role="listbox"
					aria-label={menuAriaLabel}
					data-align={align}
					data-state={presence.state}
					data-exiting={presence.exiting ? "true" : undefined}
					data-kbd-active={kbdActive && focusedId ? "true" : undefined}
					inert={presence.exiting || undefined}
					aria-hidden={presence.exiting || undefined}
					style={menuWidth ? { width: `min(${menuWidth}px, calc(100vw - 32px))` } : undefined}
					onKeyDown={handleMenuKeyDown}
				>
					{searchable && onSearchChange && (
						<div className="model-opt-search">
							<SettingsSearch label={searchPlaceholder} value={searchQuery} onChange={onSearchChange} />
						</div>
					)}
					<div ref={listScrollRef} className="tier-2-menu-list model-opt-list">
						{topOption && (
							<>
								{renderOption(topOption)}
								<hr className="menu-sep" />
							</>
						)}
						{loading && options.length === 0 ? (
							<p className="model-opt-empty">正在加载模型列表…</p>
						) : errorNode ? (
							errorNode
						) : options.length === 0 ? (
							<p className="model-opt-empty">{emptyLabel}</p>
						) : (
							options.map((opt) => renderOption(opt))
						)}
						<KbdFocusOverlay
							containerRef={listScrollRef}
							itemRefs={itemRefs}
							targetId={kbdActive && focusedId ? focusedId : null}
							style={kbdStyle}
							railPlacement="inside"
							insetX={2}
							bracketOutset={0}
						/>
					</div>
					{footerHint && <p className="model-opt-hint">{footerHint}</p>}
				</div>
			)}
		</div>
	);
}
