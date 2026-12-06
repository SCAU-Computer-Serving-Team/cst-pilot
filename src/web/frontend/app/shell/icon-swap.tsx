import type { ReactNode } from "react";

/**
 * 双层叠放微确认图标切换（对齐 storybook.html `iconSwap`：进入 240ms --ease-spring，还原 150ms --ease-out，无模糊、零布局偏移）。
 */
export function IconSwap({
	active,
	idle,
	swapped,
	size = 14,
	className = "",
}: {
	active: boolean;
	idle: ReactNode;
	swapped: ReactNode;
	size?: number;
	className?: string;
}) {
	return (
		<span
			className={className ? `icon-swap ${className}` : "icon-swap"}
			data-swapped={active ? "true" : "false"}
			style={{ width: size, height: size }}
			aria-hidden="true"
		>
			<span className="icon-swap-layer icon-swap-idle">{idle}</span>
			<span className="icon-swap-layer icon-swap-active">{swapped}</span>
		</span>
	);
}
