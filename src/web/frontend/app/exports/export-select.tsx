import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

export function ExportSelect<T extends string>({
	label,
	value,
	items,
	disabled,
	onChange,
	triggerRef,
	kbdHint = false,
}: {
	label: string;
	value: T;
	items: readonly { id: T; label: string; disabled?: boolean; title?: string }[];
	disabled: boolean;
	onChange: (value: T) => void;
	triggerRef?: (el: HTMLElement | null) => void;
	kbdHint?: boolean;
}) {
	const groupRef = useRef<HTMLDivElement | null>(null);
	const itemRefs = useRef<Map<T, HTMLButtonElement>>(new Map());
	const selectedRef = useRef(value);
	const pillMountedRef = useRef(false);
	const [pill, setPill] = useState<{ left: number; width: number; instant: boolean } | null>(null);
	const labelId = `export-seg-${label}`;

	const measurePill = useCallback((instant: boolean) => {
		const el = itemRefs.current.get(selectedRef.current);
		if (!el || el.offsetWidth <= 0) return;
		const left = el.offsetLeft;
		const width = el.offsetWidth;
		setPill((prev) => (prev?.left === left && prev.width === width ? prev : { left, width, instant }));
	}, []);

	useLayoutEffect(() => {
		selectedRef.current = value;
		measurePill(!pillMountedRef.current);
		pillMountedRef.current = true;
	}, [measurePill, value]);

	useEffect(() => {
		const group = groupRef.current;
		if (!group || typeof ResizeObserver !== "function") return;
		const observer = new ResizeObserver(() => measurePill(true));
		observer.observe(group);
		return () => observer.disconnect();
	}, [measurePill]);

	return (
		<div className="export-quality-field" data-disabled={disabled || undefined}>
			<div className="export-label-row">
				<span className="export-field-label" id={labelId}>
					{label}
				</span>
				{kbdHint && <span className="export-kbd-hint">← → 切换</span>}
			</div>
			<div
				ref={(node) => {
					groupRef.current = node;
					triggerRef?.(node);
				}}
				className="export-quality-segmented"
				data-pill-ready={pill ? "true" : undefined}
				role="toolbar"
				aria-labelledby={labelId}
			>
				{pill && (
					<span
						className="export-quality-pill"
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
					return (
						<button
							key={item.id}
							ref={(node) => {
								if (node) itemRefs.current.set(item.id, node);
								else itemRefs.current.delete(item.id);
							}}
							type="button"
							aria-pressed={selected}
							disabled={itemDisabled}
							title={item.title}
							className="export-quality-option"
							data-selected={selected || undefined}
							onClick={() => {
								if (itemDisabled) return;
								onChange(item.id);
							}}
						>
							{item.label}
						</button>
					);
				})}
			</div>
		</div>
	);
}
