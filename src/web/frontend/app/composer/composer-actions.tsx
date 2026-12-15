import { Button } from "@heroui/react";
import { ArrowUp, Plus, Scissors, Square } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useCallback, useRef, useState } from "react";
import { IconSwap } from "../shell/icon-swap";
import { KbdFocusOverlay, type KeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { resolveToolbarNavKey } from "../shell/keyboard-navigation";

export function ComposerActions({
	attachmentDisabled,
	captureDisabled,
	children,
	kbdStyle,
	onAttach,
	onCapture,
	onSubmit,
	stopping,
	submitDisabled,
	submitLabel,
}: {
	attachmentDisabled: boolean;
	captureDisabled?: boolean;
	children: ReactNode;
	kbdStyle: KeyboardFocusStyle;
	onAttach: (files: File[]) => void;
	onCapture?: () => void;
	onSubmit: () => void;
	stopping: boolean;
	submitDisabled: boolean;
	submitLabel: string;
}) {
	const fileInput = useRef<HTMLInputElement>(null);
	const footerRef = useRef<HTMLDivElement>(null);
	const footerItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const [footerKbdActive, setFooterKbdActive] = useState(false);
	const [footerActiveId, setFooterActiveId] = useState<string | null>(null);
	const clearFooterKbd = useCallback(() => setFooterKbdActive(false), []);
	usePointerMutex(footerKbdActive, clearFooterKbd);

	function handleFooterKeyDown(event: KeyboardEvent<HTMLDivElement>) {
		if (event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (event.key === "Tab") {
			setFooterKbdActive(true);
			return;
		}
		const container = footerRef.current;
		if (!container) return;
		const buttons = Array.from(container.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
		if (!buttons.length) return;
		const curIdx = buttons.indexOf(document.activeElement as HTMLButtonElement);
		if (curIdx < 0) return;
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
			curIdx,
			buttons.length,
		);
		if (nextIdx === null || nextIdx === curIdx) return;
		event.preventDefault();
		const target = buttons[nextIdx];
		if (!target) return;
		const key = `footer-${nextIdx}`;
		footerItemRefs.current.set(key, target);
		setFooterKbdActive(true);
		setFooterActiveId(key);
		target.focus({ preventScroll: true });
	}

	return (
		<div
			ref={footerRef}
			role="toolbar"
			aria-label="输入框操作栏"
			className="composer-actions"
			data-kbd-active={footerKbdActive && footerActiveId !== null ? "true" : undefined}
			style={{ position: "relative" }}
			onKeyDown={handleFooterKeyDown}
			onFocus={(event) => {
				const container = footerRef.current;
				if (!container || !(event.target instanceof HTMLButtonElement)) return;
				const buttons = Array.from(container.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
				const idx = buttons.indexOf(event.target);
				if (idx >= 0) {
					const key = `footer-${idx}`;
					footerItemRefs.current.set(key, event.target);
					setFooterActiveId(key);
					if (event.target.matches(":focus-visible")) setFooterKbdActive(true);
				}
			}}
			onBlur={(event) => {
				const next = event.relatedTarget;
				if (next instanceof Node && footerRef.current?.contains(next)) return;
				setFooterActiveId(null);
				setFooterKbdActive(false);
			}}
		>
			<input
				ref={fileInput}
				className="visually-hidden"
				type="file"
				tabIndex={-1}
				accept="image/png,image/jpeg,image/gif,image/webp"
				multiple
				aria-label="选择图片"
				onChange={(event) => {
					onAttach([...(event.target.files ?? [])]);
					event.target.value = "";
				}}
			/>
			<Button
				variant="ghost"
				isIconOnly
				className="btn-icon sm-28 composer-icon"
				aria-label="添加图片"
				isDisabled={attachmentDisabled}
				onPress={() => fileInput.current?.click()}
			>
				<Plus size={16} aria-hidden="true" />
			</Button>
			{onCapture && (
				<Button
					variant="ghost"
					isIconOnly
					className="btn-icon sm-28 composer-icon"
					aria-label="框选截图"
					isDisabled={attachmentDisabled || captureDisabled}
					onPress={onCapture}
				>
					<Scissors size={15} className="capture-scissors-icon" aria-hidden="true" />
				</Button>
			)}
			<span className="composer-spacer" />
			{children}
			<Button
				isIconOnly
				isDisabled={submitDisabled}
				className="tier-1-btn-primary composer-send"
				data-stopping={stopping || undefined}
				aria-label={submitLabel}
				onPress={onSubmit}
			>
				<IconSwap
					active={stopping}
					size={14}
					idle={<ArrowUp size={14} aria-hidden="true" />}
					swapped={<Square size={12} fill="currentColor" aria-hidden="true" />}
				/>
			</Button>
			<KbdFocusOverlay
				containerRef={footerRef}
				itemRefs={footerItemRefs}
				targetId={footerKbdActive ? footerActiveId : null}
				style={kbdStyle}
				railPlacement="bottom"
				bracketOutset={3}
			/>
		</div>
	);
}
