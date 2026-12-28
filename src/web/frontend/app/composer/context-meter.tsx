import { ChevronRight } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Link } from "react-router";
import type { SessionTotalsSummary } from "../data/insights-api";
import { fmtCostInline } from "../insights/format";
import { usePanelDismiss } from "../shell/panel-dismiss";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { formatContextCapacityText } from "./context-spring";
import { useAnimatedContextMetrics } from "./use-animated-context";
import type { SessionContextUsage } from "./use-session-usage";

type ContextUsage = SessionContextUsage | null;
const RING_CIRCUMFERENCE = 2 * Math.PI * 5.5;

export function ContextMeter({
	sessionId,
	usage,
	cacheHitRate,
	sessionTotals,
	provider,
	modelLabel,
	onOpen,
}: {
	sessionId?: string;
	usage: ContextUsage;
	cacheHitRate: number | null;
	sessionTotals?: SessionTotalsSummary | null;
	provider: string;
	modelLabel?: string;
	onOpen?: () => void;
}) {
	const rawPercent = Math.max(0, Math.min(100, usage?.percent ?? 0));
	const ringOffset = RING_CIRCUMFERENCE * (1 - rawPercent / 100);
	const panelId = useId();
	const wrap = useRef<HTMLFieldSetElement>(null);
	const panel = useRef<HTMLElement>(null);
	const trigger = useRef<HTMLButtonElement>(null);
	const pointerActivating = useRef(false);
	const shell = useWorkspaceShell();
	const [hovered, setHovered] = useState(false);
	const [focused, setFocused] = useState(false);
	const [pinned, setPinned] = useState(false);
	const [dismissed, setDismissed] = useState(false);
	const open = (pinned || hovered || focused) && !dismissed && !shell?.appActive;
	const sessionKey = sessionId ?? "empty";
	const animated = useAnimatedContextMetrics({
		sessionKey,
		active: open,
		tokens: usage?.tokens ?? null,
		percent: usage?.percent ?? null,
		cacheHitRate,
	});
	const estimated = usage?.source === "estimated";
	const barWarn = (animated.percent ?? 0) >= 85;
	const ringWarn = rawPercent >= 85;
	useEffect(() => {
		if (open) onOpen?.();
	}, [open, onOpen]);
	useEffect(() => {
		if (shell?.appActive) {
			setPinned(false);
			setHovered(false);
			setFocused(false);
			setDismissed(true);
		}
	}, [shell?.appActive]);
	usePanelDismiss(
		open,
		() => {
			if (panel.current?.contains(document.activeElement)) trigger.current?.focus();
			setPinned(false);
			setDismissed(true);
		},
		wrap,
		trigger,
	);
	const breakdown = usage?.breakdown;
	const catTools = (breakdown?.toolResults ?? 0) + (breakdown?.toolCalls ?? 0);
	const catDialog = (breakdown?.messages ?? 0) + (breakdown?.thinking ?? 0);
	const catSysDef = (breakdown?.system ?? 0) + (breakdown?.toolDefinitions ?? 0);
	const catSkillsInject =
		(breakdown?.skills ?? 0) +
		(breakdown?.hooks ?? 0) +
		(breakdown?.compactionSummary ?? 0) +
		(breakdown?.branchSummary ?? 0);
	const catSum = catTools + catDialog + catSysDef + catSkillsInject;
	const pctOf = (v: number) => (catSum > 0 ? Math.round((v / catSum) * 100) : 0);
	const catSegments = [
		{ key: "tools", label: "工具", value: catTools, pct: pctOf(catTools), color: "var(--context-cat-tools)" },
		{ key: "dialog", label: "对话", value: catDialog, pct: pctOf(catDialog), color: "var(--context-cat-dialog)" },
		{ key: "sys", label: "系统与定义", value: catSysDef, pct: pctOf(catSysDef), color: "var(--context-cat-sys)" },
		{
			key: "inject",
			label: "技能与注入",
			value: catSkillsInject,
			pct: pctOf(catSkillsInject),
			color: "var(--context-cat-inject)",
		},
	];
	const fillPercent = Math.max(0, Math.min(100, animated.percent ?? rawPercent));
	const showCstoaPoints = sessionTotals?.cstoaUsed === true;
	const cacheHitDisplay =
		sessionTotals == null
			? "—"
			: sessionTotals.cacheHitRate == null
				? "暂无缓存数据"
				: `${(sessionTotals.cacheHitRate * 100).toFixed(1)}%`;
	const insightsTarget = sessionId ? `/insights?tab=session&sessionId=${encodeURIComponent(sessionId)}` : "/insights";
	// biome-ignore lint/correctness/useExhaustiveDependencies: 提供商变化会移动触发按钮，打开面板时重新计算视口边界。
	useLayoutEffect(() => {
		if (!open) return;
		const place = () => {
			const element = panel.current;
			if (!element) return;
			element.style.removeProperty("--context-shift");
			const rect = element.getBoundingClientRect();
			const shift =
				rect.left < 16
					? 16 - rect.left
					: rect.right > window.innerWidth - 16
						? window.innerWidth - 16 - rect.right
						: 0;
			element.style.setProperty("--context-shift", `${shift}px`);
		};
		place();
		window.addEventListener("resize", place);
		return () => window.removeEventListener("resize", place);
	}, [open, provider]);

	return (
		<fieldset
			ref={wrap}
			className="context-meter-wrap"
			aria-label="上下文"
			data-open={open}
			onPointerEnter={(event) => {
				if (event.pointerType !== "mouse") return;
				setHovered(true);
				setDismissed(false);
			}}
			onPointerLeave={(event) => {
				if (event.pointerType !== "mouse") return;
				setHovered(false);
			}}
			onFocusCapture={(event) => {
				if (pointerActivating.current) return;
				const target = event.target;
				if (
					panel.current?.contains(target as Node) ||
					(target instanceof Element && target.matches(":focus-visible"))
				) {
					setFocused(true);
					setDismissed(false);
				}
			}}
			onBlurCapture={(event) => {
				if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) {
					setFocused(false);
					setPinned(false);
				}
			}}
		>
			<button
				ref={trigger}
				type="button"
				className="btn-icon sm-28 context-meter"
				data-open={open || undefined}
				aria-expanded={open}
				aria-controls={panelId}
				aria-label={usage?.percent == null ? "上下文用量未知" : `上下文用量 ${Math.round(rawPercent)}%`}
				onPointerDown={() => {
					pointerActivating.current = true;
					queueMicrotask(() => {
						pointerActivating.current = false;
					});
				}}
				onPointerCancel={() => {
					pointerActivating.current = false;
				}}
				onClick={() => {
					pointerActivating.current = false;
					if (pinned || (open && focused && !hovered)) {
						setPinned(false);
						setDismissed(true);
					} else {
						setDismissed(false);
						setPinned(true);
					}
				}}
			>
				<svg
					key={sessionKey}
					className="context-ring"
					width="14"
					height="14"
					viewBox="0 0 14 14"
					aria-hidden="true"
				>
					<circle cx="7" cy="7" r="5.5" fill="none" stroke="var(--border-strong)" strokeWidth="2" />
					<circle
						className="context-ring-value"
						data-warn={ringWarn || undefined}
						cx="7"
						cy="7"
						r="5.5"
						fill="none"
						stroke="var(--accent-solid)"
						strokeWidth="2"
						strokeDasharray={RING_CIRCUMFERENCE}
						strokeDashoffset={ringOffset}
						strokeLinecap="round"
						transform="rotate(-90 7 7)"
						style={{ opacity: rawPercent > 0 ? 1 : 0 }}
					/>
				</svg>
			</button>
			<section
				className="tier-2-glass context-panel"
				ref={panel}
				id={panelId}
				aria-label="上下文信息"
				aria-hidden={!open || undefined}
				inert={!open || undefined}
			>
				<span className="context-row">
					<span className="context-label">上下文容量</span>
					<span className="context-value">
						{formatContextCapacityText(animated.tokens, usage?.contextWindow ?? 0, animated.percent, estimated)}
					</span>
				</span>
				{catSum > 0 ? (
					<>
						<span className="context-stacked-bar" aria-hidden="true">
							<span className="context-stacked-fill" style={{ width: `${fillPercent.toFixed(2)}%` }}>
								{catSegments
									.filter((seg) => seg.value > 0)
									.map((seg) => (
										<span
											key={seg.key}
											style={{
												flex: seg.value,
												background: seg.color,
											}}
										/>
									))}
							</span>
						</span>
						<span className="context-cats">
							{catSegments.map((seg) => (
								<span key={seg.key} className="context-cat-item">
									<i className="context-cat-dot" style={{ background: seg.color }} />
									<span>
										{seg.label} {seg.pct}%
									</span>
								</span>
							))}
						</span>
					</>
				) : (
					<span className="context-progress" aria-hidden="true">
						<span data-warn={barWarn || undefined} style={{ transform: `scaleX(${animated.barRatio})` }} />
					</span>
				)}
				<span className="context-divider" aria-hidden="true" />
				<span className="context-row context-row--sub">
					<span className="context-label">平均缓存命中率</span>
					<span className="context-value context-value--strong">{cacheHitDisplay}</span>
				</span>
				<span className="context-row context-row--sub">
					<span className="context-label">API计费</span>
					<span className="context-value context-value--strong">
						{sessionTotals ? fmtCostInline(sessionTotals.apiCost) : "—"}
					</span>
				</span>
				{showCstoaPoints && (
					<span className="context-row context-row--sub">
						<span className="context-label">CSTOA 积分</span>
						<span className="context-value context-value--strong">
							{(sessionTotals?.cstoaPoints ?? 0).toLocaleString("en-US")} 积分
						</span>
					</span>
				)}
				<Link
					className="context-insights-link"
					to={insightsTarget}
					viewTransition
					onClick={() => {
						setPinned(false);
						setHovered(false);
						setFocused(false);
					}}
				>
					<span>查看此会话上下文洞察</span>
					<span
						style={{
							display: "inline-flex",
							alignItems: "center",
							gap: "4px",
							color: "var(--text-muted)",
							fontWeight: 400,
						}}
					>
						{modelLabel ? <span>{modelLabel}</span> : null}
						<ChevronRight size={12} aria-hidden="true" />
					</span>
				</Link>
			</section>
		</fieldset>
	);
}
