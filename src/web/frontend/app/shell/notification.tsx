import {
	type CSSProperties,
	createContext,
	type ReactNode,
	useContext,
	useEffect,
	useId,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { readDurationMs, readEasing } from "./motion-tokens";
import { NotificationLifetime } from "./notification-lifetime";
import { rubberband } from "./use-drawer-gesture";

type NotificationProps = {
	children: ReactNode;
	className: string;
	label: string;
	kind?: "info" | "success" | "warning" | "danger";
	/** Zero keeps recovery and deletion notices persistent. */
	duration?: number;
	/** Refresh one notification in place without stacking another surface. */
	lifetimeKey?: number;
	onDismiss?: () => void;
};
type ExitStyle = CSSProperties & {
	"--notification-exit-opacity": string;
	"--notification-exit-transform": string;
};
type Notice = { id: string; props: NotificationProps; exiting: boolean; exitStyle?: ExitStyle };
type Registry = {
	update: (id: string, props: NotificationProps) => void;
	remove: (id: string) => void;
	complete: (id: string) => void;
};
const NotificationRegistry = createContext<Registry | null>(null);

/** Keep the surface mounted through its exit, including route-owned and recovery notifications. */
export function NotificationRegion({
	children,
	contentInset = 0,
	inert = false,
	hasHeader = false,
}: {
	children: ReactNode;
	contentInset?: number;
	inert?: boolean;
	hasHeader?: boolean;
}) {
	const [notices, setNotices] = useState<Notice[]>([]);
	const registry = useMemo<Registry>(
		() => ({
			update(id, props) {
				setNotices((current) =>
					current.some((notice) => notice.id === id)
						? current.map((notice) => (notice.id === id ? { id, props, exiting: false } : notice))
						: [...current, { id, props, exiting: false }],
				);
			},
			remove(id) {
				const node = document.getElementById(id);
				const style = node && getComputedStyle(node);
				const exitStyle: ExitStyle | undefined = style
					? {
							"--notification-exit-opacity": style.opacity,
							"--notification-exit-transform": style.transform,
						}
					: undefined;
				setNotices((current) =>
					current.map((notice) =>
						notice.id === id && !notice.exiting ? { ...notice, exiting: true, exitStyle } : notice,
					),
				);
			},
			complete(id) {
				setNotices((current) => current.filter((notice) => notice.id !== id || !notice.exiting));
			},
		}),
		[],
	);
	return (
		<NotificationRegistry value={registry}>
			{children}
			<div
				className="notification-region"
				data-has-header={hasHeader ? "true" : undefined}
				inert={inert || undefined}
				aria-hidden={inert || undefined}
				style={{ "--notification-inset": `${contentInset}px` } as CSSProperties}
			>
				{notices.map((notice) => (
					<NotificationSurface key={notice.id} notice={notice} registry={registry} />
				))}
			</div>
		</NotificationRegistry>
	);
}

export function Notification({
	children,
	className,
	label,
	kind = "info",
	duration = 0,
	lifetimeKey = 0,
	onDismiss,
}: NotificationProps) {
	const registry = useContext(NotificationRegistry);
	const id = useId();
	useLayoutEffect(() => {
		registry?.update(id, { children, className, label, kind, duration, lifetimeKey, onDismiss });
	}, [registry, id, children, className, label, kind, duration, lifetimeKey, onDismiss]);
	useLayoutEffect(() => () => registry?.remove(id), [registry, id]);
	return null;
}

function NotificationSurface({ notice, registry }: { notice: Notice; registry: Registry }) {
	const { id, props, exiting } = notice;
	const { children, className, label, kind, duration = 0, lifetimeKey = 0, onDismiss } = props;
	const dismissible = Boolean(onDismiss);
	const element = useRef<HTMLOutputElement>(null);
	const [entered, setEntered] = useState(false);
	const lifetime = useRef<NotificationLifetime | null>(null);
	const dismiss = useRef(onDismiss);
	dismiss.current = onDismiss;
	useLayoutEffect(() => {
		const node = element.current;
		if (!node) return;
		let active = true;
		const media = matchMedia("(prefers-reduced-motion: reduce)");
		const finish = () => {
			if (!active) return;
			if (exiting) registry.complete(id);
			else setEntered(true);
		};
		const animations = node.getAnimations();
		if (media.matches || document.hidden || !animations.length) finish();
		else void Promise.allSettled(animations.map((animation) => animation.finished)).then(finish);
		const changed = () => {
			if (media.matches) finish();
		};
		media.addEventListener("change", changed);
		return () => {
			active = false;
			media.removeEventListener("change", changed);
		};
	}, [exiting, registry, id]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: 每次保存成功重置当前通知的展示时间。
	useEffect(() => {
		if (!entered || exiting || duration <= 0) return;
		const timer = new NotificationLifetime(duration, () => dismiss.current?.());
		lifetime.current = timer;
		const node = element.current;
		if (node?.matches(":hover")) timer.pause("pointer");
		if (node?.contains(document.activeElement)) timer.pause("focus");
		const visibility = () => (document.hidden ? timer.pause("hidden") : timer.resume("hidden"));
		document.addEventListener("visibilitychange", visibility);
		visibility();
		return () => {
			timer.dispose();
			lifetime.current = null;
			document.removeEventListener("visibilitychange", visibility);
		};
	}, [duration, entered, exiting, lifetimeKey]);
	useEffect(() => {
		const node = element.current;
		if (!node || exiting || !dismissible) return;
		let pointerId: number | null = null;
		let startX = 0;
		let startY = 0;
		let startDy = 0;
		let startOpacity = 1;
		let dragging = false;
		let currentDy = 0;
		let samples: Array<{ y: number; t: number }> = [];
		let rebound: Animation | undefined;

		const computeVelocityY = (now: number) => {
			const cutoff = now - 90;
			while (samples.length && samples[0]!.t < cutoff) samples.shift();
			if (samples.length < 2) return 0;
			const first = samples[0]!;
			const last = samples[samples.length - 1]!;
			const dt = last.t - first.t;
			return dt > 0 ? ((last.y - first.y) / dt) * 1000 : 0;
		};

		const onPointerDown = (event: PointerEvent) => {
			if (pointerId !== null) return;
			if (event.pointerType === "mouse" && event.button !== 0) return;
			const target = event.target as HTMLElement | null;
			if (target?.closest("button, a, input, textarea, select, summary, .notification-disclosure")) return;
			pointerId = event.pointerId;
			startX = event.clientX;
			startY = event.clientY;
			startDy = 0;
			startOpacity = 1;
			dragging = false;
			currentDy = 0;
			samples = [{ y: event.clientY, t: event.timeStamp }];
		};
		const onPointerMove = (event: PointerEvent) => {
			if (pointerId !== event.pointerId) return;
			const dx = event.clientX - startX;
			const dy = event.clientY - startY;
			if (!dragging) {
				if (Math.abs(dy) < 6 && Math.abs(dx) < 6) return;
				if (Math.abs(dx) > Math.abs(dy)) {
					pointerId = null;
					return;
				}
				const computed = getComputedStyle(node);
				startDy = computed.transform === "none" ? 0 : new DOMMatrixReadOnly(computed.transform).m42;
				startOpacity = Number(computed.opacity) || 1;
				rebound?.cancel();
				rebound = undefined;
				dragging = true;
				lifetime.current?.pause("drag");
				try {
					node.setPointerCapture(event.pointerId);
				} catch {
					/* 合成事件不支持捕获时静默降级 */
				}
			}
			const rawDy = startDy + dy;
			const offset = rawDy <= 0 ? rawDy : rubberband(rawDy, 72, 0.3);
			currentDy = offset;
			node.style.transform = `translate3d(0, ${offset}px, 0)`;
			node.style.opacity = String(Math.max(0.35, Math.min(startOpacity, 1 - Math.max(0, -offset) / 140)));
			samples.push({ y: event.clientY, t: event.timeStamp });
			if (samples.length > 8) samples.shift();
		};
		const finishDrag = (event: PointerEvent, cancelled: boolean) => {
			if (pointerId !== event.pointerId) return;
			const wasDragging = dragging;
			const dy = currentDy;
			pointerId = null;
			dragging = false;
			try {
				if (node.hasPointerCapture(event.pointerId)) node.releasePointerCapture(event.pointerId);
			} catch {
				/* 忽略释放失败 */
			}
			if (!wasDragging) return;
			const vy = cancelled ? 0 : computeVelocityY(event.timeStamp);
			if (!cancelled && (dy <= -32 || (vy <= -320 && dy <= -12))) {
				dismiss.current?.();
				return;
			}
			const startTransform = node.style.transform || "translate3d(0, 0, 0)";
			const startOpacity = node.style.opacity || "1";
			node.style.removeProperty("transform");
			node.style.removeProperty("opacity");
			lifetime.current?.resume("drag");
			if (window.matchMedia("(prefers-reduced-motion: reduce)").matches || typeof node.animate !== "function")
				return;
			rebound = node.animate(
				[
					{ transform: startTransform, opacity: startOpacity },
					{ transform: "translate3d(0, 0, 0)", opacity: 1 },
				],
				{
					duration: readDurationMs(node, "--normal", 240),
					easing: readEasing(node),
				},
			);
		};
		const onPointerUp = (event: PointerEvent) => finishDrag(event, false);
		const onPointerCancel = (event: PointerEvent) => finishDrag(event, true);
		const onLostCapture = (event: PointerEvent) => {
			if (event.target === node) finishDrag(event, true);
		};

		node.addEventListener("pointerdown", onPointerDown);
		node.addEventListener("pointermove", onPointerMove);
		node.addEventListener("lostpointercapture", onLostCapture);
		window.addEventListener("pointerup", onPointerUp);
		window.addEventListener("pointercancel", onPointerCancel);
		return () => {
			rebound?.cancel();
			node.style.removeProperty("transform");
			node.style.removeProperty("opacity");
			node.removeEventListener("pointerdown", onPointerDown);
			node.removeEventListener("pointermove", onPointerMove);
			node.removeEventListener("lostpointercapture", onLostCapture);
			window.removeEventListener("pointerup", onPointerUp);
			window.removeEventListener("pointercancel", onPointerCancel);
			if (pointerId !== null && node.hasPointerCapture(pointerId)) node.releasePointerCapture(pointerId);
			lifetime.current?.resume("drag");
		};
	}, [exiting, dismissible]);
	return (
		<output
			id={id}
			ref={element}
			style={notice.exitStyle}
			className={`tier-2-glass notification ${className}`}
			role={kind === "danger" ? "alert" : undefined}
			aria-label={label}
			aria-live={exiting ? "off" : kind === "danger" ? "assertive" : "polite"}
			aria-atomic="true"
			aria-hidden={exiting || undefined}
			inert={exiting}
			data-kind={kind}
			data-dismissible={onDismiss ? "true" : undefined}
			data-state={exiting ? "closing" : entered ? "open" : "entering"}
			onPointerEnter={(event) => {
				if (event.pointerType === "mouse") lifetime.current?.pause("pointer");
			}}
			onPointerLeave={(event) => {
				if (event.pointerType === "mouse") lifetime.current?.resume("pointer");
			}}
			onFocusCapture={() => lifetime.current?.pause("focus")}
			onBlurCapture={(event) => {
				if (!event.currentTarget.contains(event.relatedTarget)) lifetime.current?.resume("focus");
			}}
		>
			{children}
		</output>
	);
}

/** The icon owns disclosure; the floating text never changes the notification's row height. */
export function NotificationDetail({ icon, children }: { icon: ReactNode; children: ReactNode }) {
	const id = useId();
	const [open, setOpen] = useState(false);
	return (
		<fieldset
			aria-label="通知详情"
			className="notification-disclosure"
			onKeyDown={(event) => {
				if (event.key !== "Escape") return;
				event.preventDefault();
				event.stopPropagation();
				event.currentTarget.querySelector<HTMLButtonElement>(".notification-detail-trigger")?.focus();
				setOpen(false);
			}}
			onPointerEnter={(event) => {
				if (event.pointerType === "mouse") setOpen(true);
			}}
			onPointerLeave={(event) => {
				if (event.pointerType === "mouse" && !event.currentTarget.contains(document.activeElement)) setOpen(false);
			}}
			onBlur={(event) => {
				if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
			}}
		>
			<button
				type="button"
				className="notification-detail-trigger"
				aria-label="查看通知详情"
				aria-controls={id}
				aria-expanded={open}
				onFocus={() => setOpen(true)}
				onClick={() => setOpen((current) => !current)}
			>
				{icon}
			</button>
			<section id={id} className="notification-detail" aria-label="通知详情" data-open={open} inert={!open}>
				{children}
			</section>
		</fieldset>
	);
}
