import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
	InsightsContextBreakdown,
	InsightsDailyTrendBucket,
	InsightsDnaItem,
	InsightsEvolutionStep,
	InsightsHeatmapDay,
} from "../data/insights-api";
import { buildDeltaBarGradient, buildEvolutionTicks } from "./evolution-helpers";
import { computeDailyTrendLayout, fmtDateMd, fmtDateSlash, fmtDeltaTokens, fmtTokens } from "./format";

export type TrendMetric = "tokens" | "cache" | "points";
export type HeatMetric = "session" | "token";
export type EvoMode = "total" | "delta";

const HEAT_WEEKDAY_LABELS = ["周一", "", "周三", "", "周五", "", "周日"] as const;

const DNA_COLOR: Record<string, string> = {
	system: "var(--insight-cat-sys)",
	tool_definitions: "var(--insight-cat-tool-def)",
	hooks: "var(--insight-cat-inject)",
	skills: "var(--insight-cat-skill)",
	tool_results: "var(--insight-cat-tool-result)",
	tool_calls: "var(--insight-cat-tool-call)",
	messages: "var(--insight-cat-dialog)",
	thinking: "var(--insight-cat-thinking)",
	compaction_summary: "var(--insight-cat-summary)",
};

interface DailyTrendChartProps {
	dailyTrend: InsightsDailyTrendBucket[];
	metric: TrendMetric;
}

export const DailyTrendChart = memo(function DailyTrendChart({ dailyTrend, metric }: DailyTrendChartProps) {
	const barsStageRef = useRef<HTMLDivElement>(null);
	const stageRectRef = useRef<{ left: number; width: number }>({ left: 0, width: 0 });
	const [stageWidth, setStageWidth] = useState(0);
	const [hoverBarIdx, setHoverBarIdx] = useState<number | null>(null);
	const [hoverBarX, setHoverBarX] = useState<number>(0);
	const [hoverSnap, setHoverSnap] = useState<boolean>(true);
	const [hoverScrub, setHoverScrub] = useState<boolean>(false);
	const rafRef = useRef<number | null>(null);
	const pendingXRef = useRef<number | null>(null);

	const measureStage = useCallback(() => {
		const el = barsStageRef.current;
		if (!el) return;
		const rect = el.getBoundingClientRect();
		stageRectRef.current = { left: rect.left, width: rect.width };
		setStageWidth((prev) => (Math.abs(prev - rect.width) > 0.5 ? rect.width : prev));
	}, []);

	useEffect(() => {
		const el = barsStageRef.current;
		if (!el) return;
		measureStage();
		if (typeof ResizeObserver === "function") {
			const ro = new ResizeObserver(() => measureStage());
			ro.observe(el);
			return () => ro.disconnect();
		}
		window.addEventListener("resize", measureStage);
		return () => window.removeEventListener("resize", measureStage);
	}, [measureStage]);

	useEffect(() => {
		return () => {
			if (rafRef.current != null) window.cancelAnimationFrame(rafRef.current);
		};
	}, []);

	// 数据集变化时清空悬停索引并刷新宽度测量，避免越界或跨区间残留
	const prevTrendRef = useRef(dailyTrend);
	useEffect(() => {
		if (prevTrendRef.current === dailyTrend) return;
		prevTrendRef.current = dailyTrend;
		setHoverBarIdx(null);
		setHoverSnap(true);
		setHoverScrub(false);
		measureStage();
	}, [dailyTrend, measureStage]);

	const trendValues = useMemo(() => {
		return dailyTrend.map((b) => {
			if (metric === "cache") return b.cacheHitRate != null ? b.cacheHitRate * 100 : 0;
			if (metric === "points") return b.cstoaPoints;
			return b.tokens;
		});
	}, [dailyTrend, metric]);

	const trendMax = useMemo(() => {
		if (metric === "cache") return 100;
		const m = Math.max(0, ...trendValues);
		return m > 0 ? m : 1;
	}, [trendValues, metric]);

	const peakIndex = useMemo(() => {
		let bestIdx = -1;
		let bestVal = 0;
		trendValues.forEach((v, idx) => {
			if (v > bestVal) {
				bestVal = v;
				bestIdx = idx;
			}
		});
		return bestIdx;
	}, [trendValues]);

	const yTicks = useMemo(() => {
		if (metric === "cache") {
			return [
				{ id: "y3", label: "100%" },
				{ id: "y2", label: "75%" },
				{ id: "y1", label: "50%" },
				{ id: "y0", label: "0" },
			];
		}
		if (metric === "points") {
			return [
				{ id: "y3", label: Math.round(trendMax).toLocaleString("en-US") },
				{ id: "y2", label: Math.round((trendMax * 2) / 3).toLocaleString("en-US") },
				{ id: "y1", label: Math.round(trendMax / 3).toLocaleString("en-US") },
				{ id: "y0", label: "0" },
			];
		}
		return [
			{ id: "y3", label: fmtTokens(trendMax) },
			{ id: "y2", label: fmtTokens((trendMax * 2) / 3) },
			{ id: "y1", label: fmtTokens(trendMax / 3) },
			{ id: "y0", label: "0" },
		];
	}, [trendMax, metric]);

	const layout = useMemo(() => computeDailyTrendLayout(dailyTrend.length), [dailyTrend.length]);

	const xTickIndices = useMemo(() => {
		const n = dailyTrend.length;
		if (n === 0) return [];
		const effectiveWidth = stageWidth > 0 ? Math.max(stageWidth, layout.minWidthPx ?? 0) : 800;
		const maxTicks = Math.min(8, Math.max(2, Math.floor(effectiveWidth / 64)));
		if (n <= maxTicks) return dailyTrend.map((_, i) => i);
		const step = Math.ceil((n - 1) / Math.max(1, maxTicks - 1));
		const idxs: number[] = [];
		for (let i = 0; i < n - 1; i += step) idxs.push(i);
		if (idxs[idxs.length - 1] !== n - 1) idxs.push(n - 1);
		return idxs;
	}, [dailyTrend, stageWidth, layout.minWidthPx]);

	const applyPointerX = useCallback(
		(clientX: number) => {
			const len = dailyTrend.length;
			const { left, width } = stageRectRef.current;
			if (len === 0 || width <= 0) return;
			const relX = Math.max(0, Math.min(width - 1, clientX - left));
			const slotW = width / len;
			const idx = Math.max(0, Math.min(len - 1, Math.floor(relX / slotW)));
			const rawCx = idx * slotW + slotW / 2;
			const cx = Math.max(22, Math.min(width - 22, rawCx));
			setHoverBarIdx((prev) => {
				const wasActive = prev !== null;
				setHoverSnap(!wasActive);
				setHoverScrub(wasActive);
				return idx;
			});
			setHoverBarX(cx);
		},
		[dailyTrend.length],
	);

	const handlePointerEnter = (ev: React.PointerEvent<HTMLDivElement>) => {
		if (ev.pointerType === "touch") return;
		measureStage();
		applyPointerX(ev.clientX);
	};

	const handlePointerMove = (ev: React.PointerEvent<HTMLDivElement>) => {
		if (ev.pointerType === "touch") return;
		pendingXRef.current = ev.clientX;
		if (rafRef.current != null) return;
		rafRef.current = window.requestAnimationFrame(() => {
			rafRef.current = null;
			if (pendingXRef.current != null) {
				applyPointerX(pendingXRef.current);
				pendingXRef.current = null;
			}
		});
	};

	const handlePointerLeave = () => {
		pendingXRef.current = null;
		if (rafRef.current != null) {
			window.cancelAnimationFrame(rafRef.current);
			rafRef.current = null;
		}
		setHoverBarIdx(null);
		setHoverSnap(true);
		setHoverScrub(false);
	};

	const formatTrendValue = (bucket: InsightsDailyTrendBucket, val: number): string => {
		if (metric === "cache") {
			return bucket.cacheHitRate != null ? `${Math.round(val)}%` : "—";
		}
		if (metric === "points") return Math.round(val).toLocaleString("en-US");
		return fmtTokens(val);
	};

	return (
		<div className="ci-bars-daily-wrap">
			<div className="ci-y-daily">
				{yTicks.map((t) => (
					<span key={t.id}>{t.label}</span>
				))}
			</div>
			<div className="ci-daily-right ci-plot-scroll" onScroll={measureStage}>
				<div
					className="ci-daily-inner"
					style={layout.minWidthPx != null ? { minWidth: `${layout.minWidthPx}px` } : undefined}
				>
					<div>
						<div
							ref={barsStageRef}
							className="ci-bars-daily"
							style={{ gap: `${layout.gapPx}px` }}
							data-has-hover={hoverBarIdx !== null ? "true" : undefined}
							data-scrub={hoverScrub ? "true" : undefined}
							onPointerEnter={handlePointerEnter}
							onPointerMove={handlePointerMove}
							onPointerLeave={handlePointerLeave}
						>
							{dailyTrend.map((bucket, idx) => {
								const val = trendValues[idx] ?? 0;
								const ratio = Math.max(0, Math.min(1, val / trendMax));
								const barH = val > 0 ? Math.max(4, Math.round(ratio * 118)) : 0;
								const isPeak = idx === peakIndex && val > 0;
								const barBg =
									metric === "cache"
										? "var(--status-success)"
										: isPeak
											? "var(--insight-bar-4)"
											: ratio >= 0.4
												? "var(--insight-bar-2)"
												: "var(--insight-bar-1)";
								return (
									<div
										key={bucket.date}
										className="ci-daily-col"
										data-peak={isPeak ? "true" : "false"}
										data-hot={hoverBarIdx === idx ? "true" : "false"}
									>
										<span
											className="ci-daily-val"
											data-edge={
												idx === dailyTrend.length - 1 && dailyTrend.length > 1
													? "last"
													: idx === 0 && dailyTrend.length > 1
														? "first"
														: undefined
											}
											style={{
												transform:
													idx === dailyTrend.length - 1 && dailyTrend.length > 1
														? `translateY(${-barH - 4}px)`
														: idx === 0 && dailyTrend.length > 1
															? `translateY(${-barH - 4}px)`
															: `translate(-50%, ${-barH - 4}px)`,
											}}
										>
											{formatTrendValue(bucket, val)}
										</span>
										<span className="ci-daily-trk">
											<span
												className="ci-daily-bar"
												style={{
													display: "block",
													transform: `translateY(${118 - barH}px)`,
													background: barBg,
												}}
											/>
										</span>
									</div>
								);
							})}
						</div>
						<div className="ci-axis-x" />
					</div>
					<div className="ci-x-axis-wrap">
						<div className="ci-x-daily" data-dim={hoverBarIdx !== null ? "true" : undefined}>
							{xTickIndices.map((dataIdx, pos) => {
								const slotW = dailyTrend.length > 0 ? stageWidth / dailyTrend.length : 0;
								const tickX = dataIdx * slotW + slotW / 2;
								const colliding = hoverBarIdx !== null && Math.abs(tickX - hoverBarX) < 46;
								const isPeakTick = dataIdx === peakIndex && dailyTrend.length > 1;
								return (
									<span
										key={dailyTrend[dataIdx]?.date ?? pos}
										className={isPeakTick ? "ci-x-daily-peak" : undefined}
										data-clear={colliding ? "true" : undefined}
									>
										{fmtDateMd(dailyTrend[dataIdx]?.date ?? "")}
									</span>
								);
							})}
						</div>
						<span
							className="ci-x-hover"
							data-show={hoverBarIdx !== null ? "true" : undefined}
							data-snap={hoverSnap ? "true" : undefined}
							style={{
								transform: `translate3d(${Math.round(hoverBarX)}px, 0, 0) translateX(-50%)`,
							}}
						>
							{hoverBarIdx !== null ? fmtDateMd(dailyTrend[hoverBarIdx]?.date ?? "") : ""}
						</span>
					</div>
				</div>
			</div>
		</div>
	);
});

interface ActivityHeatmapChartProps {
	days: InsightsHeatmapDay[];
	metric: HeatMetric;
	selectedDate: string | null;
	onSelectDate: (date: string | null) => void;
}

export const ActivityHeatmapChart = memo(function ActivityHeatmapChart({
	days,
	metric,
	selectedDate,
	onSelectDate,
}: ActivityHeatmapChartProps) {
	const heatGridRef = useRef<HTMLDivElement>(null);
	const dwellTimerRef = useRef<number | null>(null);
	const [heatTipPending, setHeatTipPending] = useState(false);
	const [heatTip, setHeatTip] = useState<{
		open: boolean;
		glide: boolean;
		instant: boolean;
		x: number;
		y: number;
		text: string;
	}>({ open: false, glide: false, instant: true, x: -9999, y: -9999, text: "" });

	const heatRows = useMemo(() => {
		const weekCols = Math.ceil(days.length / 7);
		const vals = days.map((d) => (metric === "session" ? d.sessions : d.tokens));
		const maxVal = Math.max(1, ...vals);
		const levelOf = (v: number) => {
			if (v <= 0) return 0;
			const ratio = v / maxVal;
			if (ratio <= 0.25) return 1;
			if (ratio <= 0.5) return 2;
			if (ratio <= 0.75) return 3;
			return 4;
		};
		const rows: {
			dayIdx: number;
			cells: { date: string; value: number; level: number }[];
		}[] = [];
		for (let r = 0; r < 7; r++) {
			const cells: { date: string; value: number; level: number }[] = [];
			for (let c = 0; c < weekCols; c++) {
				const idx = c * 7 + r;
				const item = days[idx];
				if (item) {
					const val = metric === "session" ? item.sessions : item.tokens;
					cells.push({ date: item.date, value: val, level: levelOf(val) });
				}
			}
			rows.push({ dayIdx: r, cells });
		}
		return rows;
	}, [days, metric]);

	const hideHeatTooltip = useCallback(() => {
		if (dwellTimerRef.current != null) {
			window.clearTimeout(dwellTimerRef.current);
			dwellTimerRef.current = null;
		}
		setHeatTipPending(false);
		setHeatTip((prev) => (prev.open ? { ...prev, open: false, glide: false } : prev));
	}, []);

	useEffect(() => {
		return () => {
			if (dwellTimerRef.current != null) {
				window.clearTimeout(dwellTimerRef.current);
				dwellTimerRef.current = null;
			}
		};
	}, []);

	useEffect(() => {
		if (!heatTip.open && !heatTipPending) return;
		const dismiss = () => hideHeatTooltip();
		window.addEventListener("scroll", dismiss, true);
		window.addEventListener("resize", dismiss);
		window.addEventListener("blur", dismiss);
		return () => {
			window.removeEventListener("scroll", dismiss, true);
			window.removeEventListener("resize", dismiss);
			window.removeEventListener("blur", dismiss);
		};
	}, [heatTip.open, heatTipPending, hideHeatTooltip]);

	const showHeatTooltip = (target: HTMLElement, text: string) => {
		const rect = target.getBoundingClientRect();
		const maxTipW = Math.min(320, Math.max(120, window.innerWidth - 16));
		const estHalfW = Math.min(maxTipW / 2, Math.max(82, text.length * 4.2 + 16));
		const gridRect = heatGridRef.current?.getBoundingClientRect();
		const minX = Math.max(12, gridRect?.left ?? 12) + estHalfW;
		const maxX = Math.min(window.innerWidth - 12, gridRect?.right ?? window.innerWidth - 12) - estHalfW;
		const rawX = rect.left + rect.width / 2;
		const x = Math.round(Math.max(Math.min(minX, maxX), Math.min(maxX, rawX)));
		const y = Math.round(rect.top < 42 ? rect.bottom + 28 : rect.top - 6);
		const reducedMotion =
			typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

		if (heatTip.open || reducedMotion) {
			if (dwellTimerRef.current != null) {
				window.clearTimeout(dwellTimerRef.current);
				dwellTimerRef.current = null;
			}
			setHeatTipPending(false);
			setHeatTip({
				open: true,
				glide: heatTip.open && !reducedMotion,
				instant: reducedMotion,
				x,
				y,
				text,
			});
			return;
		}
		if (dwellTimerRef.current != null) window.clearTimeout(dwellTimerRef.current);
		setHeatTipPending(true);
		dwellTimerRef.current = window.setTimeout(() => {
			dwellTimerRef.current = null;
			setHeatTipPending(false);
			setHeatTip({ open: true, glide: false, instant: false, x, y, text });
		}, 80);
	};

	const rangeText =
		days.length > 0
			? days[0].date.slice(0, 4) !== days[days.length - 1].date.slice(0, 4)
				? `${fmtDateSlash(days[0].date)} – ${fmtDateSlash(days[days.length - 1].date)}`
				: `${fmtDateMd(days[0].date)} – ${fmtDateMd(days[days.length - 1].date)}`
			: "";

	return (
		<>
			<div className="ci-plot-scroll">
				<div ref={heatGridRef} className="ci-heat-grid" onPointerLeave={hideHeatTooltip}>
					{heatRows.map((row) => (
						<div key={row.dayIdx} className="ci-heat-hr">
							<span className="ci-heat-wl">{HEAT_WEEKDAY_LABELS[row.dayIdx]}</span>
							{row.cells.map((cell) => {
								const labelVal = metric === "session" ? `${cell.value} 会话` : fmtTokens(cell.value);
								const tipText = `${fmtDateSlash(cell.date)} · ${labelVal}`;
								const isSel = selectedDate === cell.date;
								return (
									<button
										key={cell.date}
										type="button"
										className="ci-hcell"
										data-selected={isSel ? "true" : "false"}
										aria-pressed={isSel}
										aria-label={tipText}
										style={{ background: `var(--insight-bar-${cell.level})` }}
										onPointerEnter={(ev) => showHeatTooltip(ev.currentTarget, tipText)}
										onFocus={(ev) => showHeatTooltip(ev.currentTarget, tipText)}
										onBlur={hideHeatTooltip}
										onClick={() => onSelectDate(isSel ? null : cell.date)}
									/>
								);
							})}
						</div>
					))}
				</div>
			</div>
			<div className="ci-heat-leg">
				<span>{rangeText}</span>
				<span className="ci-heat-sws">
					<span>少</span>
					{[0, 1, 2, 3, 4].map((lv) => (
						<i key={lv} className="ci-heat-sw" style={{ background: `var(--insight-bar-${lv})` }} />
					))}
					<span>多</span>
				</span>
			</div>
			<div
				className="ci-float-tip"
				data-open={heatTip.open ? "true" : "false"}
				data-glide={heatTip.glide ? "true" : "false"}
				data-instant={heatTip.instant ? "true" : "false"}
				style={{
					transform: `translate3d(${heatTip.x}px, ${heatTip.y}px, 0) translate(-50%, -100%) scale(${heatTip.open ? 1 : 0.96})`,
				}}
			>
				{heatTip.text}
			</div>
		</>
	);
});

interface EvolutionChartProps {
	evolution: InsightsEvolutionStep[];
	mode: EvoMode;
	dna?: InsightsDnaItem[];
	breakdown?: InsightsContextBreakdown;
}

export const EvolutionChart = memo(function EvolutionChart({ evolution, mode, dna, breakdown }: EvolutionChartProps) {
	const evoStageRef = useRef<HTMLDivElement>(null);
	const stageRectRef = useRef<{ left: number; width: number }>({ left: 0, width: 0 });
	const [stageWidth, setStageWidth] = useState(0);
	const [hoverEvoIdx, setHoverEvoIdx] = useState<number | null>(null);
	const [hoverEvoX, setHoverEvoX] = useState<number>(0);
	const [hoverEvoSnap, setHoverEvoSnap] = useState<boolean>(true);
	const [hoverEvoScrub, setHoverEvoScrub] = useState<boolean>(false);
	const rafRef = useRef<number | null>(null);
	const pendingXRef = useRef<number | null>(null);

	const measureStage = useCallback(() => {
		const el = evoStageRef.current;
		if (!el) return;
		const rect = el.getBoundingClientRect();
		stageRectRef.current = { left: rect.left, width: rect.width };
		setStageWidth((prev) => (Math.abs(prev - rect.width) > 0.5 ? rect.width : prev));
	}, []);

	useEffect(() => {
		const el = evoStageRef.current;
		if (!el) return;
		measureStage();
		if (typeof ResizeObserver === "function") {
			const ro = new ResizeObserver(() => measureStage());
			ro.observe(el);
			return () => ro.disconnect();
		}
		window.addEventListener("resize", measureStage);
		return () => window.removeEventListener("resize", measureStage);
	}, [measureStage]);

	useEffect(() => {
		return () => {
			if (rafRef.current != null) window.cancelAnimationFrame(rafRef.current);
		};
	}, []);

	const prevEvoRef = useRef(evolution);
	useEffect(() => {
		if (prevEvoRef.current === evolution) return;
		prevEvoRef.current = evolution;
		setHoverEvoIdx(null);
		setHoverEvoSnap(true);
		setHoverEvoScrub(false);
		measureStage();
	}, [evolution, measureStage]);

	const evoMaxTotal = useMemo(() => Math.max(1, ...evolution.map((s) => s.tokensAfter)), [evolution]);

	const { evoMaxPosDelta, evoMaxNegDelta } = useMemo(() => {
		let maxPos = 0;
		let maxNeg = 0;
		for (const s of evolution) {
			if (s.deltaTokens > maxPos) maxPos = s.deltaTokens;
			if (s.deltaTokens < 0 && -s.deltaTokens > maxNeg) maxNeg = -s.deltaTokens;
		}
		return { evoMaxPosDelta: maxPos, evoMaxNegDelta: maxNeg };
	}, [evolution]);

	const evoTicks = useMemo(() => buildEvolutionTicks(evolution), [evolution]);

	const deltaYScale = useMemo(() => {
		const pos = evoMaxPosDelta > 0 ? evoMaxPosDelta : 1;
		const neg = evoMaxNegDelta > 0 ? evoMaxNegDelta : pos;
		return { pos, neg };
	}, [evoMaxPosDelta, evoMaxNegDelta]);

	const applyPointerX = useCallback(
		(clientX: number) => {
			const len = evolution.length;
			const { left, width } = stageRectRef.current;
			if (len === 0 || width <= 0) return;
			const relX = Math.max(0, Math.min(width - 1, clientX - left));
			const slotW = width / len;
			const idx = Math.max(0, Math.min(len - 1, Math.floor(relX / slotW)));
			const cx = Math.max(24, Math.min(width - 24, idx * slotW + slotW / 2));
			setHoverEvoIdx((prev) => {
				const wasActive = prev !== null;
				setHoverEvoSnap(!wasActive);
				setHoverEvoScrub(wasActive);
				return idx;
			});
			setHoverEvoX(cx);
		},
		[evolution.length],
	);

	const handlePointerEnter = (ev: React.PointerEvent<HTMLDivElement>) => {
		if (ev.pointerType === "touch") return;
		measureStage();
		applyPointerX(ev.clientX);
	};

	const handlePointerMove = (ev: React.PointerEvent<HTMLDivElement>) => {
		if (ev.pointerType === "touch") return;
		pendingXRef.current = ev.clientX;
		if (rafRef.current != null) return;
		rafRef.current = window.requestAnimationFrame(() => {
			rafRef.current = null;
			if (pendingXRef.current != null) {
				applyPointerX(pendingXRef.current);
				pendingXRef.current = null;
			}
		});
	};

	const clearEvoHover = () => {
		pendingXRef.current = null;
		if (rafRef.current != null) {
			window.cancelAnimationFrame(rafRef.current);
			rafRef.current = null;
		}
		setHoverEvoIdx(null);
		setHoverEvoSnap(true);
		setHoverEvoScrub(false);
	};

	if (evolution.length === 0) {
		return <div className="ci-muted">暂无轮次演进数据</div>;
	}

	return (
		<div className="ci-evo-wrap" data-mode={mode}>
			<div className="ci-y-evo" data-mode={mode}>
				{mode === "total" ? (
					<>
						<span>{fmtTokens(evoMaxTotal)}</span>
						<span>{fmtTokens(evoMaxTotal / 2)}</span>
						<span>0</span>
					</>
				) : (
					<>
						<span>+{fmtTokens(deltaYScale.pos)}</span>
						<span>+{fmtTokens(deltaYScale.pos / 2)}</span>
						<span>0</span>
						<span>-{fmtTokens(deltaYScale.neg / 2)}</span>
						<span>-{fmtTokens(deltaYScale.neg)}</span>
					</>
				)}
			</div>
			<div className="ci-evo-right ci-plot-scroll" onScroll={measureStage}>
				<div
					className="ci-evo-inner"
					style={evolution.length > 48 ? { minWidth: `${evolution.length * 10}px` } : undefined}
				>
					<div>
						<div
							ref={evoStageRef}
							className="ci-evo-bars"
							data-mode={mode}
							style={evolution.length > 64 ? { gap: "2px" } : undefined}
							data-has-hover={hoverEvoIdx !== null ? "true" : undefined}
							data-scrub={hoverEvoScrub ? "true" : undefined}
							onPointerEnter={handlePointerEnter}
							onPointerMove={handlePointerMove}
							onPointerLeave={clearEvoHover}
						>
							<div className="ci-evo-grid" data-show={mode === "delta" ? "true" : "false"} aria-hidden="true">
								<span style={{ top: "16px" }} />
								<span style={{ top: "49.5px" }} />
								<span style={{ top: "116.5px" }} />
								<span style={{ top: "150px" }} />
							</div>
							<div className="ci-zero-line" data-mode={mode} data-show={mode === "delta" ? "true" : "false"} />
							{evolution.map((step, idx) => {
								const isLast = idx === evolution.length - 1;
								const isNeg = step.deltaTokens < 0;
								let clipPath = "";
								let barBg = "var(--insight-bar-2)";
								let valTop = 0;
								let valText = "";
								let isCompactTone = false;
								let compactTagTop: number | null = null;

								if (mode === "total") {
									const hPx =
										step.tokensAfter > 0
											? Math.max(4, Math.round((step.tokensAfter / evoMaxTotal) * 116))
											: 0;
									const topPx = 121 - hPx;
									clipPath =
										hPx > 0
											? `inset(${topPx}px 0px 0px 0px round 3px 3px 0px 0px)`
											: "inset(121px 0px 0px 0px)";
									barBg = step.isCompaction
										? "var(--insight-cat-summary)"
										: isLast
											? "var(--accent-solid)"
											: "var(--insight-bar-2)";
									valTop = topPx - 24;
									valText = fmtTokens(step.tokensAfter);
									isCompactTone = step.isCompaction;
								} else if (isNeg) {
									const denom = Math.max(1, evoMaxNegDelta);
									const hPx = Math.max(4, Math.round((Math.abs(step.deltaTokens) / denom) * 62));
									clipPath = `inset(84px 0px ${Math.max(0, 172 - (84 + hPx))}px 0px round 0px 0px 3px 3px)`;
									barBg = step.isCompaction ? "var(--insight-cat-summary)" : "var(--insight-reserve-compact)";
									valTop = 61;
									valText = fmtDeltaTokens(step.deltaTokens);
									isCompactTone = true;
									if (step.isCompaction) {
										compactTagTop = Math.min(172 - 20, 84 + hPx + 4);
									}
								} else if (step.deltaTokens > 0) {
									const denom = Math.max(1, evoMaxPosDelta);
									const hPx = Math.max(4, Math.round((step.deltaTokens / denom) * 62));
									const topPx = Math.max(0, 83 - hPx);
									clipPath = `inset(${topPx}px 0px 89px 0px round 3px 3px 0px 0px)`;
									barBg = buildDeltaBarGradient(idx, topPx, 83, evolution, dna, breakdown);
									valTop = Math.max(0, topPx - 20);
									valText = fmtDeltaTokens(step.deltaTokens);
								} else {
									clipPath = "inset(83px 0px 89px 0px)";
									barBg = "var(--insight-bar-2)";
									valTop = 61;
									valText = "0";
								}

								return (
									<button
										key={step.entryId}
										type="button"
										className="ci-evo-col"
										data-hot={hoverEvoIdx === idx ? "true" : "false"}
										aria-label={`步 #${step.stepIndex} ${valText}`}
										onFocus={(ev) => {
											measureStage();
											const sr = stageRectRef.current;
											if (sr.width <= 0) return;
											const r = ev.currentTarget.getBoundingClientRect();
											setHoverEvoSnap(hoverEvoIdx === null);
											setHoverEvoIdx(idx);
											setHoverEvoX(Math.max(24, Math.min(sr.width - 24, r.left - sr.left + r.width / 2)));
										}}
										onBlur={clearEvoHover}
									>
										<span
											className="ci-evo-val"
											data-compact={isCompactTone ? "true" : "false"}
											style={{ transform: `translate3d(-50%, ${valTop}px, 0)` }}
										>
											{valText}
										</span>
										<div
											className="ci-evo-bar"
											data-compaction-delta={
												mode === "delta" && isNeg && step.isCompaction ? "true" : undefined
											}
											style={{ clipPath, background: barBg }}
										/>
										{compactTagTop !== null && (
											<span
												className="ci-evo-compact-tag"
												style={{ transform: `translate3d(-50%, ${compactTagTop}px, 0)` }}
											>
												压缩回收 -{fmtTokens(Math.abs(step.deltaTokens))}
											</span>
										)}
									</button>
								);
							})}
						</div>
						<div className="ci-axis-x" />
					</div>
					<div className="ci-x-axis-wrap">
						<div className="ci-x-evo" data-dim={hoverEvoIdx !== null ? "true" : undefined}>
							{evoTicks.map((tk) => {
								const slotW = evolution.length > 0 ? stageWidth / evolution.length : 0;
								const tickX = tk.idx * slotW + slotW / 2;
								const colliding = hoverEvoIdx !== null && Math.abs(tickX - hoverEvoX) < 52;
								return (
									<span
										key={`${tk.idx}-${tk.label}`}
										className={tk.compact ? "ci-warn" : undefined}
										style={tk.compact ? { fontWeight: 500 } : undefined}
										data-clear={colliding ? "true" : undefined}
									>
										{tk.label}
									</span>
								);
							})}
						</div>
						<span
							className="ci-x-hover"
							data-show={hoverEvoIdx !== null ? "true" : undefined}
							data-snap={hoverEvoSnap ? "true" : undefined}
							data-compact={hoverEvoIdx !== null && evolution[hoverEvoIdx]?.isCompaction ? "true" : "false"}
							style={{
								transform: `translate3d(${Math.round(hoverEvoX)}px, 0, 0) translateX(-50%)`,
							}}
						>
							{hoverEvoIdx !== null ? `步 #${evolution[hoverEvoIdx]?.stepIndex ?? hoverEvoIdx + 1}` : ""}
						</span>
					</div>
				</div>
			</div>
		</div>
	);
});

interface DnaStripProps {
	dna: InsightsDnaItem[];
	externalHotIndex: number | null;
	expanded?: boolean;
	onHoverChange?: (index: number | null) => void;
}

export const DnaStrip = memo(function DnaStrip({
	dna,
	externalHotIndex,
	expanded = false,
	onHoverChange,
}: DnaStripProps) {
	const dnaBarRef = useRef<HTMLDivElement>(null);
	const dnaTimerRef = useRef<number | null>(null);
	const [localHoverIdx, setLocalHoverIdx] = useState<number | null>(null);
	const [dnaTipPending, setDnaTipPending] = useState(false);
	const [dnaTip, setDnaTip] = useState<{
		open: boolean;
		glide: boolean;
		instant: boolean;
		x: number;
		y: number;
		text: string;
	}>({ open: false, glide: false, instant: true, x: -9999, y: -9999, text: "" });

	const hideDnaTip = useCallback(() => {
		if (dnaTimerRef.current != null) {
			window.clearTimeout(dnaTimerRef.current);
			dnaTimerRef.current = null;
		}
		setDnaTipPending(false);
		setLocalHoverIdx(null);
		onHoverChange?.(null);
		setDnaTip((p) => (p.open ? { ...p, open: false, glide: false } : p));
	}, [onHoverChange]);

	useEffect(() => {
		return () => {
			if (dnaTimerRef.current != null) window.clearTimeout(dnaTimerRef.current);
		};
	}, []);

	useEffect(() => {
		if (!dnaTip.open && !dnaTipPending) return;
		const dismiss = () => hideDnaTip();
		window.addEventListener("scroll", dismiss, true);
		window.addEventListener("resize", dismiss);
		window.addEventListener("blur", dismiss);
		return () => {
			window.removeEventListener("scroll", dismiss, true);
			window.removeEventListener("resize", dismiss);
			window.removeEventListener("blur", dismiss);
		};
	}, [dnaTip.open, dnaTipPending, hideDnaTip]);

	const showDnaTip = (target: HTMLElement, segIndex: number, text: string) => {
		const rect = target.getBoundingClientRect();
		const maxTipW = Math.min(320, Math.max(120, window.innerWidth - 16));
		const halfW = Math.min(maxTipW / 2, Math.max(70, text.length * 4.2 + 16));
		const barRect = dnaBarRef.current?.getBoundingClientRect();
		const minX = Math.max(12, barRect?.left ?? 12) + halfW;
		const maxX = Math.min(window.innerWidth - 12, barRect?.right ?? window.innerWidth - 12) - halfW;
		const rawX = rect.left + rect.width / 2;
		const x = Math.round(Math.max(Math.min(minX, maxX), Math.min(maxX, rawX)));
		const y = Math.round(rect.top < 42 ? rect.bottom + 28 : rect.top - 6);
		const reducedMotion =
			typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
		setLocalHoverIdx(segIndex);
		onHoverChange?.(segIndex);

		if (dnaTip.open || reducedMotion) {
			if (dnaTimerRef.current != null) {
				window.clearTimeout(dnaTimerRef.current);
				dnaTimerRef.current = null;
			}
			setDnaTipPending(false);
			setDnaTip({
				open: true,
				glide: dnaTip.open && !reducedMotion,
				instant: reducedMotion,
				x,
				y,
				text,
			});
			return;
		}
		if (dnaTimerRef.current != null) window.clearTimeout(dnaTimerRef.current);
		setDnaTipPending(true);
		dnaTimerRef.current = window.setTimeout(() => {
			dnaTimerRef.current = null;
			setDnaTipPending(false);
			setDnaTip({ open: true, glide: false, instant: false, x, y, text });
		}, 80);
	};

	if (dna.length === 0) return null;
	const activeHot = localHoverIdx ?? externalHotIndex;

	return (
		<>
			<div className="ci-dna-scroll">
				<div
					ref={dnaBarRef}
					className="ci-dna-bar"
					data-expanded={expanded ? "true" : undefined}
					style={dna.length > 80 ? { minWidth: `${dna.length * 5}px` } : undefined}
					data-has-hover={activeHot !== null ? "true" : undefined}
					onPointerLeave={hideDnaTip}
				>
					{dna.map((seg) => {
						const tipText = `${seg.label} · ${seg.estimated ? "≈" : ""}${fmtTokens(seg.tokens)}`;
						return (
							<button
								key={seg.index}
								type="button"
								className="ci-dna-seg"
								aria-label={tipText}
								data-hot={activeHot === seg.index ? "true" : "false"}
								style={{
									flex: Math.max(1, seg.tokens),
									background: DNA_COLOR[seg.category] ?? "var(--insight-bar-2)",
								}}
								onPointerEnter={(ev) => showDnaTip(ev.currentTarget, seg.index, tipText)}
								onFocus={(ev) => showDnaTip(ev.currentTarget, seg.index, tipText)}
								onBlur={hideDnaTip}
							/>
						);
					})}
				</div>
			</div>
			<div
				className="ci-float-tip"
				data-open={dnaTip.open ? "true" : "false"}
				data-glide={dnaTip.glide ? "true" : "false"}
				data-instant={dnaTip.instant ? "true" : "false"}
				style={{
					transform: `translate3d(${dnaTip.x}px, ${dnaTip.y}px, 0) translate(-50%, -100%) scale(${dnaTip.open ? 1 : 0.96})`,
				}}
			>
				{dnaTip.text}
			</div>
		</>
	);
});
