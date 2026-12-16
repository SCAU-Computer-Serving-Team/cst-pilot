import type { LucideIcon } from "lucide-react";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { KbdFocusOverlay, useKeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { resolveToolbarNavKey } from "../shell/keyboard-navigation";

export function SettingsSegment({
	label,
	value,
	items,
	disabled = false,
	busy = false,
	recessed = false,
	onChange,
	onVerticalNav,
}: {
	label: string;
	value: string;
	items: readonly { id: string; label: string; icon?: LucideIcon; disabled?: boolean }[];
	disabled?: boolean;
	busy?: boolean;
	recessed?: boolean;
	onChange: (value: string) => void;
	onVerticalNav?: (direction: -1 | 1) => boolean | undefined;
}) {
	const groupRef = useRef<HTMLDivElement>(null);
	const itemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const kbdStyle = useKeyboardFocusStyle();
	const [focusedId, setFocusedId] = useState<string | null>(null);
	const [kbdActive, setKbdActive] = useState(false);
	const [pill, setPill] = useState<{ left: number; width: number; instant: boolean } | null>(null);
	const pillMountedRef = useRef(false);
	const selectedRef = useRef(value);
	const keyboardSelection = useRef(false);
	const clearKbd = useCallback(() => setKbdActive(false), []);
	usePointerMutex(kbdActive, clearKbd);

	const measurePill = useCallback((instant: boolean) => {
		const el = itemRefs.current.get(selectedRef.current);
		if (!el) return;
		const left = el.offsetLeft;
		const width = el.offsetWidth;
		if (width <= 0) return;
		setPill((prev) => (prev?.left === left && prev.width === width ? prev : { left, width, instant }));
	}, []);

	useLayoutEffect(() => {
		selectedRef.current = value;
		measurePill(!pillMountedRef.current || keyboardSelection.current);
		keyboardSelection.current = false;
		pillMountedRef.current = true;
	}, [measurePill, value]);

	useEffect(() => {
		const group = groupRef.current;
		if (!group || typeof ResizeObserver !== "function") return;
		const observer = new ResizeObserver(() => measurePill(true));
		observer.observe(group);
		return () => observer.disconnect();
	}, [measurePill]);

	function handleKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
		if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (
			onVerticalNav &&
			!event.altKey &&
			!event.ctrlKey &&
			!event.metaKey &&
			!event.shiftKey &&
			(event.key === "ArrowUp" || event.key === "ArrowDown")
		) {
			const moved = onVerticalNav(event.key === "ArrowUp" ? -1 : 1);
			if (moved !== false) {
				event.preventDefault();
				setKbdActive(false);
				return;
			}
		}
		if (disabled || busy) return;
		const buttons = [...(groupRef.current?.querySelectorAll<HTMLElement>(".settings-chip") ?? [])];
		if (!buttons.length) return;
		const cur = Math.max(0, buttons.indexOf(document.activeElement as HTMLElement));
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
			cur,
			buttons.length,
		);
		if (nextIdx !== null) {
			event.preventDefault();
			setKbdActive(true);
			const item = items[nextIdx];
			if (item) {
				setFocusedId(item.id);
				buttons[nextIdx]?.focus();
				if (item.id !== value) {
					keyboardSelection.current = true;
					onChange(item.id);
				}
			}
		}
	}

	return (
		<div
			ref={groupRef}
			role="toolbar"
			aria-label={label}
			aria-busy={busy || undefined}
			className={recessed ? "settings-chip-group settings-chip-group--recessed" : "settings-chip-group"}
			data-pill-ready={pill ? "true" : undefined}
			data-kbd-active={kbdActive && focusedId !== null ? "true" : undefined}
			onKeyDown={handleKeyDown}
			onBlur={(event) => {
				if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
					setFocusedId(null);
					setKbdActive(false);
				}
			}}
		>
			{pill && (
				<span
					className="settings-chip-pill"
					aria-hidden="true"
					data-instant={pill.instant ? "true" : undefined}
					style={{
						transform: `translate3d(${pill.left}px, 0, 0)`,
						width: `${pill.width}px`,
					}}
				/>
			)}
			{items.map((item) => {
				const selected = item.id === value;
				const itemDisabled = disabled || Boolean(item.disabled);
				const IconComp = item.icon;
				return (
					<button
						key={item.id}
						ref={(node) => {
							if (node) itemRefs.current.set(item.id, node);
							else itemRefs.current.delete(item.id);
						}}
						type="button"
						aria-pressed={selected}
						aria-disabled={itemDisabled || busy || undefined}
						tabIndex={selected ? 0 : -1}
						disabled={itemDisabled}
						className="settings-chip"
						data-selected={selected || undefined}
						onFocus={(event) => {
							const fromKbdEntry = event.currentTarget.dataset.kbdFocusEntry === "true";
							delete event.currentTarget.dataset.kbdFocusEntry;
							setFocusedId(item.id);
							if (fromKbdEntry || event.currentTarget.matches(":focus-visible")) {
								setKbdActive(true);
							}
						}}
						onClick={(event) => {
							if (itemDisabled || busy) return;
							const fromPointer = event.detail > 0;
							if (fromPointer) setKbdActive(false);
							else setKbdActive(true);
							keyboardSelection.current = !fromPointer;
							if (!selected) onChange(item.id);
						}}
					>
						{IconComp && <IconComp size={14} aria-hidden="true" />}
						<span>{item.label}</span>
					</button>
				);
			})}
			<KbdFocusOverlay
				containerRef={groupRef}
				itemRefs={itemRefs}
				targetId={kbdActive ? focusedId : null}
				style={kbdStyle}
				railPlacement="bottom"
				bracketOutset={3}
			/>
		</div>
	);
}
