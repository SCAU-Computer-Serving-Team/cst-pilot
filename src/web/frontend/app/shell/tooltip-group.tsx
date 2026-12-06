import { Tooltip } from "@heroui/react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";

const INITIAL_DELAY_MS = 400;
const COOLDOWN_MS = 300;

let openCount = 0;
let warmUntil = 0;

function isWarmNow(): boolean {
	return openCount > 0 || performance.now() < warmUntil;
}

/**
 * 共享悬停冷却窗的 Tooltip 封装（对齐 storybook.html `tooltipGroup`）：
 * - 由单一计时器控制：首个悬停等待 400ms 过滤路过误触；
 * - 任一 Tooltip 打开期间及关闭后 300ms 冷却窗内，相邻图标 0ms 瞬时切换且跳过入场动效；
 * - 显式受控 `isOpen`，不受 React Aria 内置 500ms 全局预热窗干扰。
 */
export function ActionTooltip({
	label,
	placement = "top",
	isDisabled = false,
	children,
}: {
	label: ReactNode;
	placement?: "top" | "bottom" | "left" | "right";
	isDisabled?: boolean;
	children: ReactNode;
}) {
	const [open, setOpen] = useState(false);
	const [instant, setInstant] = useState(false);
	const slotRef = useRef<HTMLSpanElement>(null);
	const wasOpenRef = useRef(false);
	const openTimerRef = useRef<number | null>(null);

	const clearOpenTimer = useCallback(() => {
		if (openTimerRef.current !== null) {
			window.clearTimeout(openTimerRef.current);
			openTimerRef.current = null;
		}
	}, []);

	const commitOpen = useCallback((nextInstant: boolean) => {
		if (!wasOpenRef.current) {
			wasOpenRef.current = true;
			openCount += 1;
		}
		setInstant(nextInstant);
		setOpen(true);
	}, []);

	const commitClose = useCallback(() => {
		clearOpenTimer();
		if (wasOpenRef.current) {
			wasOpenRef.current = false;
			openCount = Math.max(0, openCount - 1);
			warmUntil = performance.now() + COOLDOWN_MS;
		}
		setOpen(false);
	}, [clearOpenTimer]);

	useEffect(() => {
		if (isDisabled) commitClose();
	}, [isDisabled, commitClose]);

	useEffect(() => {
		const slot = slotRef.current;
		if (!slot) return;
		const onPointerEnter = (event: PointerEvent) => {
			if (isDisabled || event.pointerType !== "mouse") return;
			clearOpenTimer();
			if (isWarmNow()) {
				commitOpen(true);
				return;
			}
			setInstant(false);
			openTimerRef.current = window.setTimeout(() => {
				openTimerRef.current = null;
				commitOpen(false);
			}, INITIAL_DELAY_MS);
		};
		const onFocusIn = (event: FocusEvent) => {
			if (isDisabled) return;
			const target = event.target as HTMLElement | null;
			if (!target?.matches(":focus-visible")) return;
			clearOpenTimer();
			commitOpen(isWarmNow());
		};
		slot.addEventListener("pointerenter", onPointerEnter);
		slot.addEventListener("pointerleave", commitClose);
		slot.addEventListener("pointerdown", commitClose);
		slot.addEventListener("focusin", onFocusIn);
		slot.addEventListener("focusout", commitClose);
		return () => {
			slot.removeEventListener("pointerenter", onPointerEnter);
			slot.removeEventListener("pointerleave", commitClose);
			slot.removeEventListener("pointerdown", commitClose);
			slot.removeEventListener("focusin", onFocusIn);
			slot.removeEventListener("focusout", commitClose);
		};
	}, [isDisabled, clearOpenTimer, commitOpen, commitClose]);

	useEffect(
		() => () => {
			clearOpenTimer();
			if (wasOpenRef.current) {
				wasOpenRef.current = false;
				openCount = Math.max(0, openCount - 1);
				warmUntil = performance.now() + COOLDOWN_MS;
			}
		},
		[clearOpenTimer],
	);

	const handleAriaOpenChange = useCallback(
		(nextOpen: boolean) => {
			if (!nextOpen) commitClose();
		},
		[commitClose],
	);

	return (
		<span ref={slotRef} className="tooltip-group-slot">
			<Tooltip
				isOpen={open && !isDisabled}
				delay={0}
				closeDelay={0}
				isDisabled={isDisabled}
				onOpenChange={handleAriaOpenChange}
			>
				{children}
				<Tooltip.Content className="app-tooltip" placement={placement} data-instant={instant ? "true" : undefined}>
					{label}
				</Tooltip.Content>
			</Tooltip>
		</span>
	);
}
