import { Tooltip } from "@heroui/react";
import {
	type ReactNode,
	type PointerEvent as ReactPointerEvent,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";

const INITIAL_DELAY_MS = 400;
const COOLDOWN_MS = 300;

let openCount = 0;
let warmUntil = 0;

function isWarmNow(): boolean {
	return openCount > 0 || performance.now() < warmUntil;
}

/**
 * 共享悬停冷却窗的 Tooltip 封装（对齐 storybook.html `tooltipGroup`）：
 * - 首个悬停等待 400ms 过滤路过误触；
 * - 任一 Tooltip 打开期间及关闭后 300ms 冷却窗内，相邻图标 0ms 瞬时切换且跳过入场动效。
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
	const [instant, setInstant] = useState(false);
	const [delay, setDelay] = useState(INITIAL_DELAY_MS);
	const wasOpenRef = useRef(false);

	useEffect(
		() => () => {
			if (wasOpenRef.current) {
				wasOpenRef.current = false;
				openCount = Math.max(0, openCount - 1);
				warmUntil = performance.now() + COOLDOWN_MS;
			}
		},
		[],
	);

	const handleOpenChange = useCallback((open: boolean) => {
		if (open) {
			if (!wasOpenRef.current) {
				wasOpenRef.current = true;
				const warm = isWarmNow();
				setInstant(warm);
				openCount += 1;
			}
		} else if (wasOpenRef.current) {
			wasOpenRef.current = false;
			openCount = Math.max(0, openCount - 1);
			warmUntil = performance.now() + COOLDOWN_MS;
		}
	}, []);

	const handlePointerEnter = useCallback((event: ReactPointerEvent<HTMLSpanElement>) => {
		if (event.pointerType !== "mouse") return;
		const warm = isWarmNow();
		setInstant(warm);
		setDelay(warm ? 0 : INITIAL_DELAY_MS);
	}, []);

	return (
		<span className="tooltip-group-slot" onPointerEnter={handlePointerEnter}>
			<Tooltip delay={delay} closeDelay={0} isDisabled={isDisabled} onOpenChange={handleOpenChange}>
				{children}
				<Tooltip.Content className="app-tooltip" placement={placement} data-instant={instant ? "true" : undefined}>
					{label}
				</Tooltip.Content>
			</Tooltip>
		</span>
	);
}
