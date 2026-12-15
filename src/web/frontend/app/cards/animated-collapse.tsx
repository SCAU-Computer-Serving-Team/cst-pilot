import { type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { collapseRetainsChildren } from "./collapse-presence";

function prefersReducedMotion(): boolean {
	return typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * 可中断、快关慢开的折叠容器（对齐 storybook.html `toggleCollapse`：开 240ms / 关 150ms `--ease-out`）。
 * 高度与透明度完全由 `useLayoutEffect` 管控，不通过 React `style` 属性覆盖，避免关闭或中途打断时首帧清零跳变。
 */
export function AnimatedCollapse({
	open,
	className,
	animateOnMount = false,
	keepMounted = false,
	children,
}: {
	open: boolean;
	className?: string;
	animateOnMount?: boolean;
	keepMounted?: boolean;
	children: ReactNode;
}) {
	const [rendered, setRendered] = useState(open);
	const retainAfterClose = collapseRetainsChildren(keepMounted, rendered);
	const boxRef = useRef<HTMLDivElement>(null);
	const bodyRef = useRef<HTMLDivElement>(null);
	const wasRenderedRef = useRef(false);
	const skipInitialOpenRef = useRef(open && !animateOnMount);

	if (open && !rendered) setRendered(true);

	useLayoutEffect(() => {
		const el = boxRef.current;
		if (!rendered || !el) {
			wasRenderedRef.current = false;
			return;
		}

		const justMounted = !wasRenderedRef.current;
		wasRenderedRef.current = true;

		if (skipInitialOpenRef.current && open) {
			skipInitialOpenRef.current = false;
			el.style.transition = "";
			el.style.height = "auto";
			el.style.opacity = "1";
			el.style.overflow = "visible";
			return;
		}
		skipInitialOpenRef.current = false;

		if (prefersReducedMotion()) {
			el.style.transition = "";
			el.style.height = open ? "auto" : "0px";
			el.style.opacity = open ? "1" : "0";
			el.style.overflow = open ? "visible" : "hidden";
			if (!open) {
				if (!retainAfterClose) {
					wasRenderedRef.current = false;
					setRendered(false);
				}
			}
			return;
		}

		if (open) {
			if (!justMounted && el.style.height === "auto") {
				el.style.opacity = "1";
				el.style.overflow = "visible";
				return;
			}
			const currentH = justMounted ? 0 : el.getBoundingClientRect().height;
			const currentOp = justMounted ? "0" : getComputedStyle(el).opacity;

			// 临时切至 auto 测量真实目标高度，随后无过渡锚定到当前帧高，再释放过渡到目标高。
			el.style.transition = "none";
			el.style.overflow = "hidden";
			el.style.height = "auto";
			const body = bodyRef.current;
			const targetH = Math.ceil(body?.getBoundingClientRect().height ?? el.getBoundingClientRect().height);
			if (Math.abs(targetH - currentH) < 1) {
				el.style.transition = "";
				el.style.height = "auto";
				el.style.opacity = "1";
				el.style.overflow = "visible";
				return;
			}
			el.style.height = `${currentH}px`;
			el.style.opacity = currentOp;
			void el.offsetHeight;
			el.style.transition = "";
			el.style.height = `${targetH}px`;
			el.style.opacity = "1";

			let settled = false;
			const settle = () => {
				if (settled) return;
				settled = true;
				el.style.height = "auto";
				el.style.overflow = "visible";
			};
			const onEnd = (event: TransitionEvent) => {
				if (event.target !== el || event.propertyName !== "height") return;
				settle();
			};
			const observer =
				body && typeof ResizeObserver !== "undefined"
					? new ResizeObserver(() => {
							if (!settled) el.style.height = `${Math.ceil(body.getBoundingClientRect().height)}px`;
						})
					: null;
			if (body) observer?.observe(body);
			el.addEventListener("transitionend", onEnd);
			const fallback = window.setTimeout(settle, 320);
			return () => {
				observer?.disconnect();
				el.removeEventListener("transitionend", onEnd);
				window.clearTimeout(fallback);
			};
		}

		const currentH = el.getBoundingClientRect().height;
		if (currentH < 1) {
			if (!retainAfterClose) {
				wasRenderedRef.current = false;
				setRendered(false);
			}
			return;
		}
		const currentOp = getComputedStyle(el).opacity;
		el.style.transition = "none";
		el.style.overflow = "hidden";
		el.style.height = `${currentH}px`;
		el.style.opacity = currentOp;
		void el.offsetHeight;
		el.style.transition = "";
		el.style.height = "0px";
		el.style.opacity = "0";

		let done = false;
		const finish = () => {
			if (done) return;
			done = true;
			if (!retainAfterClose) {
				wasRenderedRef.current = false;
				setRendered(false);
			}
		};
		const onEnd = (event: TransitionEvent) => {
			if (event.target !== el || event.propertyName !== "height") return;
			el.removeEventListener("transitionend", onEnd);
			finish();
		};
		el.addEventListener("transitionend", onEnd);
		const fallback = window.setTimeout(finish, 260);
		return () => {
			el.removeEventListener("transitionend", onEnd);
			window.clearTimeout(fallback);
		};
	}, [open, rendered, retainAfterClose]);

	if (!rendered) return null;

	const classes = className ? `animated-collapse ${className}` : "animated-collapse";
	return (
		<div ref={boxRef} className={classes} data-open={open ? "true" : "false"} inert={!open}>
			<div ref={bodyRef}>{children}</div>
		</div>
	);
}
