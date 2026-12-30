import { ChevronRight, Search, X } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ContextInsightsOverview } from "../data/insights-api";
import { searchSessionsApi } from "../data/web-state";
import { ActivityHeatmapChart, DailyTrendChart, type HeatMetric, type TrendMetric } from "./charts";
import {
	collectSearchSessionIds,
	fmtCostInline,
	fmtCostParts,
	fmtDurationMs,
	fmtPercent,
	fmtRelativeTime,
	fmtTokens,
} from "./format";
import { DEFAULT_LIST_FOLD_LIMIT, DualChevronIcon, ListFoldRow, staggerBandStyle, useGapBridgeLink } from "./shared";

type SessionSort = "updated" | "tokens" | "context";

interface OverviewTabProps {
	data: ContextInsightsOverview;
	enterKey?: string;
	selectedDate: string | null;
	onSelectHeatmapDate: (date: string | null) => void;
	onOpenSessionDetail: (sessionId: string) => void;
}

export function OverviewTab({
	data,
	enterKey = "init",
	selectedDate,
	onSelectHeatmapDate,
	onOpenSessionDetail,
}: OverviewTabProps) {
	const [trendMetric, setTrendMetric] = useState<TrendMetric>("tokens");
	const [heatMetric, setHeatMetric] = useState<HeatMetric>("token");
	const [sessionSort, setSessionSort] = useState<SessionSort>("updated");
	const [searchQuery, setSearchQuery] = useState("");
	const [remoteHits, setRemoteHits] = useState<{ query: string; ids: Set<string> } | null>(null);
	const [expandedModels, setExpandedModels] = useState<Record<string, boolean>>({});
	const [expandAllModelsList, setExpandAllModelsList] = useState(false);
	const [expandAllSessionsList, setExpandAllSessionsList] = useState(false);
	const oaLink = useGapBridgeLink();
	const qualLink = useGapBridgeLink();

	// 会话列表 WAAPI FLIP 排序补位
	const sessRowsRef = useRef<HTMLDivElement>(null);
	const prevRectsRef = useRef<Map<string, number>>(new Map());
	const flipTriggerRef = useRef(false);

	const effectiveTrendMetric: TrendMetric =
		trendMetric === "points" && !data.cstoa.usedInRange ? "tokens" : trendMetric;

	const captureSessionPositions = useCallback(() => {
		const host = sessRowsRef.current;
		if (!host) return;
		const map = new Map<string, number>();
		for (const el of host.querySelectorAll<HTMLElement>("[data-sess-id]")) {
			const sid = el.dataset.sessId;
			if (sid) map.set(sid, el.getBoundingClientRect().top);
		}
		prevRectsRef.current = map;
		flipTriggerRef.current = true;
	}, []);

	useEffect(() => {
		const trimmed = searchQuery.trim();
		if (!trimmed) {
			setRemoteHits(null);
			return;
		}
		const controller = new AbortController();
		const timer = window.setTimeout(() => {
			void collectSearchSessionIds(searchSessionsApi, trimmed, controller.signal)
				.then((ids) => {
					if (!controller.signal.aborted) {
						captureSessionPositions();
						setRemoteHits({ query: trimmed.toLowerCase(), ids });
					}
				})
				.catch(() => {
					/* 网络或取消时回退本地字段匹配 */
				});
		}, 150);
		return () => {
			window.clearTimeout(timer);
			controller.abort();
		};
	}, [searchQuery, captureSessionPositions]);

	const filteredSessions = useMemo(() => {
		const q = searchQuery.trim().toLowerCase();
		const remoteIds = remoteHits?.query === q ? remoteHits.ids : null;
		const list = data.sessions.filter((s) => {
			if (!q) return true;
			if (remoteIds?.has(s.id)) return true;
			return (
				s.title.toLowerCase().includes(q) ||
				s.model.toLowerCase().includes(q) ||
				s.provider.toLowerCase().includes(q) ||
				s.searchPreview.toLowerCase().includes(q)
			);
		});
		const sorted = [...list];
		sorted.sort((a, b) => {
			if (sessionSort === "tokens") return b.totalTokens - a.totalTokens;
			if (sessionSort === "context") return b.currentContextTokens - a.currentContextTokens;
			return b.updatedAtMs - a.updatedAtMs;
		});
		return sorted;
	}, [data.sessions, searchQuery, remoteHits, sessionSort]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: 依赖筛选/排序结果触发 WAAPI FLIP 补位动画
	useLayoutEffect(() => {
		if (!flipTriggerRef.current) return;
		flipTriggerRef.current = false;
		const reducedMotion =
			typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
		if (reducedMotion) return;
		const host = sessRowsRef.current;
		if (!host) return;
		const prev = prevRectsRef.current;
		for (const el of host.querySelectorAll<HTMLElement>("[data-sess-id]")) {
			const sid = el.dataset.sessId;
			if (!sid || typeof el.animate !== "function") continue;
			const oldTop = prev.get(sid);
			if (oldTop != null) {
				const dy = oldTop - el.getBoundingClientRect().top;
				if (Math.abs(dy) > 0.5) {
					el.animate([{ transform: `translateY(${dy}px)` }, { transform: "translateY(0)" }], {
						duration: 240,
						easing: "cubic-bezier(0.22, 1, 0.36, 1)",
					});
				}
			} else {
				el.animate(
					[
						{ opacity: 0.01, transform: "translateY(-4px)" },
						{ opacity: 1, transform: "translateY(0)" },
					],
					{ duration: 180, easing: "cubic-bezier(0.22, 1, 0.36, 1)" },
				);
			}
		}
	}, [filteredSessions]);

	const kpiCost = fmtCostParts(data.kpi.apiCost);
	const showPricedHint =
		data.kpi.apiCost.totalModels > 0 && data.kpi.apiCost.pricedModels < data.kpi.apiCost.totalModels;

	const qualityItems = [
		{
			key: "toolFailures",
			label: "工具失败",
			value: data.qualitySignals.toolFailures,
			color: "var(--status-danger)",
		},
		{
			key: "outputTruncated",
			label: "输出截断",
			value: data.qualitySignals.outputTruncated,
			color: "var(--status-warning)",
		},
		{
			key: "modelErrors",
			label: "模型报错",
			value: data.qualitySignals.modelErrors,
			color: "var(--insight-signal-danger-soft)",
		},
		{
			key: "toolDegraded",
			label: "工具降级",
			value: data.qualitySignals.toolDegraded,
			color: "var(--insight-cat-thinking)",
		},
		{
			key: "userAborted",
			label: "用户中止",
			value: data.qualitySignals.userAborted,
			color: "var(--insight-cat-tool-def)",
		},
	];

	const visibleQualityItems = qualityItems.filter((it) => it.value > 0);

	const visibleModels = useMemo(
		() => (expandAllModelsList ? data.models : data.models.slice(0, DEFAULT_LIST_FOLD_LIMIT)),
		[data.models, expandAllModelsList],
	);
	const visibleSessions = useMemo(
		() => (expandAllSessionsList ? filteredSessions : filteredSessions.slice(0, DEFAULT_LIST_FOLD_LIMIT)),
		[filteredSessions, expandAllSessionsList],
	);

	const modelKeys = useMemo(() => visibleModels.map((m) => `${m.provider}/${m.model}`), [visibleModels]);
	const allModelsExpanded = modelKeys.length > 0 && modelKeys.every((k) => Boolean(expandedModels[k]));
	const toggleAllModels = () => {
		const next: Record<string, boolean> = {};
		if (!allModelsExpanded) {
			for (const k of modelKeys) next[k] = true;
		}
		setExpandedModels(next);
	};

	return (
		<div className="ci-tab-panel" data-page="overview" data-testid="insights-overview-tab">
			{/* Xi4Au 顶部四格 KPI */}
			<div key={`${enterKey}-b0`} className="ci-kpi-4 ci-enter-band" style={staggerBandStyle(0)}>
				<div className="ci-kpi-c">
					<span className="ci-kpi-lbl">计费 Token</span>
					<span className="ci-kpi-val">{fmtTokens(data.kpi.totalTokens)}</span>
				</div>
				<div className="ci-kpi-vdiv-54" />
				<div className="ci-kpi-c">
					<div className="ci-kpi-label-row">
						<span className="ci-kpi-lbl">API计费</span>
						{showPricedHint && (
							<span className="ci-kpi-hint">
								已计价 {data.kpi.apiCost.pricedModels}/{data.kpi.apiCost.totalModels}
							</span>
						)}
					</div>
					<span className="ci-kpi-val">
						<span>{kpiCost.primary}</span>
						{kpiCost.secondary && <span className="ci-kpi-usd">+ {kpiCost.secondary}</span>}
					</span>
				</div>
				<div className="ci-kpi-vdiv-54" />
				<div className="ci-kpi-c">
					<span className="ci-kpi-lbl">平均缓存命中</span>
					<span className="ci-kpi-val">{fmtPercent(data.kpi.cacheHitRate)}</span>
				</div>
				<div className="ci-kpi-vdiv-54" />
				<div className="ci-kpi-c">
					<span className="ci-kpi-lbl">工具调用</span>
					<span className="ci-kpi-val">{data.kpi.toolCalls.toLocaleString("en-US")}</span>
				</div>
			</div>

			{/* Mx3Wa 每日趋势（GPU translateY + 分档色 + 峰值常驻读数 + 连续扫掠） */}
			<section key={`${enterKey}-b1`} className="ci-block-16 ci-enter-band" style={staggerBandStyle(1)}>
				<div className="ci-sec-head">
					<span className="ci-sec-title">每日趋势</span>
					<div className="ci-light-seg" role="tablist" aria-label="趋势指标">
						<button
							type="button"
							className="ci-light-opt"
							data-active={effectiveTrendMetric === "tokens" ? "true" : "false"}
							onClick={() => setTrendMetric("tokens")}
						>
							Token
						</button>
						<button
							type="button"
							className="ci-light-opt"
							data-active={effectiveTrendMetric === "cache" ? "true" : "false"}
							onClick={() => setTrendMetric("cache")}
						>
							缓存命中
						</button>
						{data.cstoa.usedInRange && (
							<button
								type="button"
								className="ci-light-opt"
								data-active={effectiveTrendMetric === "points" ? "true" : "false"}
								onClick={() => setTrendMetric("points")}
							>
								积分
							</button>
						)}
					</div>
				</div>
				<DailyTrendChart dailyTrend={data.dailyTrend} metric={effectiveTrendMetric} />
			</section>

			{/* x6593 CSTOA 积分与近半年活跃度（上下各占满 864px 整行） */}
			<section key={`${enterKey}-b2`} className="ci-oa-heat ci-enter-band" style={staggerBandStyle(2)}>
				{data.cstoa.usedInRange && (
					<div
						className="ci-oa-col ci-link-box"
						data-hot={oaLink.hotId ?? undefined}
						onPointerLeave={oaLink.clearNow}
					>
						<div className="ci-block-12">
							<div className="ci-sec-head ci-sec-head-end" style={{ height: "28px" }}>
								<span className="ci-sec-title">CSTOA 积分</span>
								<span className="ci-num" style={{ display: "inline-flex", gap: "6px" }}>
									<span className="ci-muted">当前余额</span>
									<span className="ci-secondary">
										{data.cstoa.balance != null ? data.cstoa.balance.toLocaleString("en-US") : "—"}
									</span>
								</span>
							</div>
							<div style={{ display: "flex", alignItems: "flex-end", gap: "6px" }}>
								<span className="ci-kpi-val ci-num">{data.cstoa.totalPoints.toLocaleString("en-US")}</span>
								<span className="ci-muted" style={{ paddingBottom: "3px" }}>
									积分
								</span>
							</div>
							<div className="ci-seg-strip">
								{data.cstoa.models.map((m, idx) =>
									m.points > 0 ? (
										<span
											key={m.model}
											data-link={m.model}
											data-hot={oaLink.hotId === m.model ? "true" : undefined}
											title={`${m.model} · ${m.points.toLocaleString("en-US")} 积分`}
											style={{
												flex: m.points,
												background:
													idx === 0
														? "var(--insight-bar-4)"
														: idx === 1
															? "var(--insight-cat-dialog)"
															: "var(--insight-bar-2)",
											}}
											onPointerEnter={() => oaLink.enter(m.model)}
											onPointerLeave={oaLink.leaveItem}
										/>
									) : null,
								)}
							</div>
							<div>
								{data.cstoa.models.map((m, idx) => (
									<div
										key={m.model}
										className="ci-oa-row"
										data-link={m.model}
										data-hot={oaLink.hotId === m.model ? "true" : undefined}
										onPointerEnter={() => oaLink.enter(m.model)}
										onPointerLeave={oaLink.leaveItem}
									>
										<span style={{ display: "inline-flex", alignItems: "center", gap: "8px" }}>
											<i
												className="ci-sq6 ci-leg-dot"
												style={{
													background:
														idx === 0
															? "var(--insight-bar-4)"
															: idx === 1
																? "var(--insight-cat-dialog)"
																: "var(--insight-bar-2)",
												}}
											/>
											<span className="ci-mono">{m.model}</span>
										</span>
										<span style={{ display: "inline-flex", gap: "14px" }}>
											<span className="ci-primary">{m.points.toLocaleString("en-US")}</span>
											<span className="ci-muted" style={{ width: "52px", textAlign: "right" }}>
												{m.share.toFixed(1)}%
											</span>
										</span>
									</div>
								))}
							</div>
						</div>
					</div>
				)}
				<div className="ci-heat-col">
					<div className="ci-sec-head" style={{ height: "28px" }}>
						<span className="ci-sec-title">近半年活跃度</span>
						<div className="ci-light-seg ci-light-seg-tight">
							<button
								type="button"
								className="ci-light-opt"
								data-active={heatMetric === "session" ? "true" : "false"}
								aria-pressed={heatMetric === "session"}
								onClick={() => setHeatMetric("session")}
							>
								会话
							</button>
							<button
								type="button"
								className="ci-light-opt"
								data-active={heatMetric === "token" ? "true" : "false"}
								aria-pressed={heatMetric === "token"}
								onClick={() => setHeatMetric("token")}
							>
								Token
							</button>
						</div>
					</div>
					<ActivityHeatmapChart
						days={data.activityHeatmap}
						metric={heatMetric}
						selectedDate={selectedDate}
						onSelectDate={onSelectHeatmapDate}
					/>
				</div>
			</section>

			{/* U4qr7y 模型使用（合并同模型思考档位 + 5 列右对齐贴齐右边缘 + 20 项折叠） */}
			<section key={`${enterKey}-b3`} className="ci-block-10 ci-enter-band" style={staggerBandStyle(3)}>
				<div className="ci-sec-head">
					<span className="ci-sec-title">模型使用</span>
					{data.models.length > 0 && (
						<button type="button" className="ci-expand-all" onClick={toggleAllModels}>
							<DualChevronIcon swapped={allModelsExpanded} />
							<span>{allModelsExpanded ? "收起全部" : "展开全部"}</span>
						</button>
					)}
				</div>
				<div className="ci-table-scroll">
					<div className="ci-mod-table-inner">
						<div className="ci-th">
							<span style={{ width: "376px", paddingLeft: "20px", flexShrink: 0 }}>模型 / 提供商</span>
							<span className="ci-num-l" style={{ width: "128px", flexShrink: 0 }}>
								轮次
							</span>
							<span className="ci-num-l" style={{ width: "124px", flexShrink: 0 }}>
								Tokens
							</span>
							<span className="ci-num-l" style={{ width: "100px", flexShrink: 0 }}>
								缓存命中
							</span>
							<span className="ci-num-r" style={{ width: "88px", flexShrink: 0 }}>
								API计费
							</span>
						</div>
						<div className="ci-div-x6" />
						{data.models.length === 0 ? (
							<div className="ci-muted" style={{ padding: "16px 0" }}>
								暂无模型请求记录
							</div>
						) : (
							<>
								{visibleModels.map((m, idx) => {
									const rowKey = `${m.provider}/${m.model}`;
									const isOpen = Boolean(expandedModels[rowKey]);
									const isLast = idx === visibleModels.length - 1;
									const provBadgeCls = m.provider === "cstoa" ? "ci-badge-accent" : "ci-badge-neutral-mono";
									const barParts = [
										{
											k: "cache",
											label: "缓存",
											val: m.cacheReadTokens,
											color: "var(--insight-cat-tool-result)",
										},
										{
											k: "input",
											label: "输入",
											val: m.inputTokens,
											color: "var(--insight-cat-dialog)",
										},
										{
											k: "output",
											label: "输出",
											val: m.outputTokens,
											color: "var(--insight-cat-thinking)",
										},
									];
									const visibleBarParts = barParts.filter((p) => p.val > 0);
									const barSum = visibleBarParts.reduce((s, p) => s + p.val, 0);
									const modelQualityItems = [
										{ k: "err", label: "报错", val: m.errorCount, cls: "ci-danger" },
										{ k: "abort", label: "中止", val: m.abortedCount, cls: "ci-primary" },
										{ k: "trunc", label: "截断", val: m.truncatedCount, cls: "ci-warn" },
									].filter((q) => q.val > 0);
									const toggle = () => setExpandedModels((prev) => ({ ...prev, [rowKey]: !prev[rowKey] }));

									return (
										<div key={rowKey} className="ci-acc-item" data-open={isOpen ? "true" : "false"}>
											<div className="ci-acc-top">
												<div className="ci-rail-col" onClick={toggle} aria-hidden="true">
													<div className="ci-rail-sp-15" />
													<span className="ci-rail-ic">
														<ChevronRight size={12} />
													</span>
													<div className="ci-rail-v" />
												</div>
												<div className="ci-acc-right">
													<button
														type="button"
														className="ci-acc-hit ci-mod-row-h"
														aria-expanded={isOpen}
														onClick={toggle}
													>
														<span
															style={{
																width: "364px",
																paddingLeft: "8px",
																display: "inline-flex",
																alignItems: "center",
																gap: "8px",
																flexShrink: 0,
																minWidth: 0,
															}}
														>
															<span
																className="ci-mono"
																style={{
																	overflow: "hidden",
																	textOverflow: "ellipsis",
																	whiteSpace: "nowrap",
																}}
															>
																{m.model}
															</span>
															<span className={`ci-badge ${provBadgeCls}`}>{m.provider}</span>
														</span>
													</button>
													<div className="ci-mod-shared-vals">
														<span
															className="ci-num-l ci-secondary"
															style={{ width: "128px", flexShrink: 0 }}
														>
															{m.requests.toLocaleString("en-US")}
														</span>
														<span
															className="ci-num-l ci-primary"
															style={{ width: "124px", flexShrink: 0 }}
														>
															{fmtTokens(m.totalTokens)}
														</span>
														<span
															className={`ci-num-l ${
																m.cacheHitRate != null && m.cacheHitRate >= 0.5
																	? "ci-ok"
																	: "ci-secondary"
															}`}
															style={{ width: "100px", flexShrink: 0 }}
														>
															{fmtPercent(m.cacheHitRate)}
														</span>
														<span
															className="ci-num-r ci-primary"
															style={{ width: "88px", flexShrink: 0 }}
														>
															{fmtCostInline(m.apiCost)}
														</span>
													</div>
													<div className="ci-row-body">
														<div className="ci-row-body-clip">
															<div className="ci-mod-detail">
																<div className="ci-mod-drow">
																	<span className="ci-muted" style={{ width: "356px", flexShrink: 0 }}>
																		基础
																	</span>
																</div>
																<div className="ci-mod-drow-tok">
																	<span className="ci-muted" style={{ width: "356px", flexShrink: 0 }}>
																		Token
																	</span>
																	<div
																		style={{
																			width: "440px",
																			display: "flex",
																			flexDirection: "column",
																			gap: "8px",
																			flexShrink: 0,
																		}}
																	>
																		<div className="ci-seg-strip ci-seg-4">
																			{barSum > 0 ? (
																				visibleBarParts.map((p) => (
																					<span
																						key={p.k}
																						title={`${p.label} · ${fmtTokens(p.val)}`}
																						style={{ flex: p.val, background: p.color }}
																					/>
																				))
																			) : (
																				<span
																					style={{ flex: 1, background: "var(--bg-surface)" }}
																				/>
																			)}
																		</div>
																		{visibleBarParts.length === 0 ? (
																			<span className="ci-muted">暂无 Token 明细</span>
																		) : (
																			<div className="ci-mod-tok-grid">
																				{visibleBarParts.map((p) => (
																					<span
																						key={p.k}
																						style={{
																							display: "inline-flex",
																							alignItems: "center",
																							gap: "6px",
																							whiteSpace: "nowrap",
																						}}
																					>
																						<i
																							className="ci-dot6"
																							style={{ background: p.color }}
																						/>
																						<span className="ci-secondary">{p.label}</span>
																						<span className="ci-primary">{fmtTokens(p.val)}</span>
																					</span>
																				))}
																			</div>
																		)}
																	</div>
																</div>
																<div className="ci-mod-drow">
																	<span className="ci-muted" style={{ width: "356px", flexShrink: 0 }}>
																		性能
																	</span>
																	<span
																		style={{
																			width: "128px",
																			display: "inline-flex",
																			gap: "6px",
																			flexShrink: 0,
																		}}
																	>
																		<span className="ci-secondary">TTFT</span>
																		<span className="ci-primary">
																			{m.avgTtftMs != null ? fmtDurationMs(m.avgTtftMs) : "—"}
																		</span>
																	</span>
																	<span
																		style={{
																			width: "124px",
																			display: "inline-flex",
																			gap: "6px",
																			flexShrink: 0,
																		}}
																	>
																		<span className="ci-secondary">思考</span>
																		<span className="ci-primary">
																			{m.avgThinkingMs != null
																				? fmtDurationMs(m.avgThinkingMs)
																				: "—"}
																		</span>
																	</span>
																	<span
																		style={{
																			width: "188px",
																			display: "inline-flex",
																			gap: "6px",
																			flexShrink: 0,
																		}}
																	>
																		<span className="ci-secondary">平均输出速率</span>
																		<span className="ci-primary">
																			{m.avgOutputTokPerSec != null
																				? `${m.avgOutputTokPerSec.toFixed(0)} tok/s`
																				: "—"}
																		</span>
																	</span>
																</div>
																<div className="ci-mod-drow">
																	<span className="ci-muted" style={{ width: "404px", flexShrink: 0 }}>
																		质量
																	</span>
																	{modelQualityItems.length === 0 ? (
																		<span className="ci-muted">无异常记录</span>
																	) : (
																		<span
																			style={{
																				width: "440px",
																				display: "inline-flex",
																				alignItems: "center",
																				flexShrink: 0,
																			}}
																		>
																			{modelQualityItems.map((q, qIdx) => (
																				<span
																					key={q.k}
																					style={{
																						width:
																							qIdx === 0
																								? "128px"
																								: qIdx === 1
																									? "124px"
																									: "188px",
																						display: "inline-flex",
																						gap: "6px",
																						flexShrink: 0,
																					}}
																				>
																					<span className="ci-secondary">{q.label}</span>
																					<span className={q.cls}>{q.val}</span>
																				</span>
																			))}
																		</span>
																	)}
																</div>
															</div>
														</div>
													</div>
												</div>
											</div>
											<div className={isLast ? "ci-div-full" : "ci-div-x6"} />
										</div>
									);
								})}
								<ListFoldRow
									expanded={expandAllModelsList}
									totalCount={data.models.length}
									onToggle={() => setExpandAllModelsList((prev) => !prev)}
								/>
							</>
						)}
					</div>
				</div>
			</section>

			{/* uEtsL 异常与质量信号（0 值默认隐藏 + 动态排版） */}
			<section
				key={`${enterKey}-b4`}
				className="ci-block-14 ci-link-box ci-enter-band"
				style={staggerBandStyle(4)}
				data-hot={qualLink.hotId ?? undefined}
				onPointerLeave={qualLink.clearNow}
			>
				<div className="ci-sec-head ci-sec-head-end">
					<span className="ci-sec-title">异常与质量信号</span>
				</div>
				{visibleQualityItems.length === 0 ? (
					<div className="ci-muted">区间内无异常与质量信号</div>
				) : (
					<>
						<div className="ci-seg-strip">
							{visibleQualityItems.map((it) => (
								<span
									key={it.key}
									data-link={it.key}
									data-hot={qualLink.hotId === it.key ? "true" : undefined}
									title={`${it.label} · ${it.value}`}
									style={{ flex: it.value, background: it.color }}
									onPointerEnter={() => qualLink.enter(it.key)}
									onPointerLeave={qualLink.leaveItem}
								/>
							))}
						</div>
						<div className="ci-anom-leg" data-compact={visibleQualityItems.length < 4 ? "true" : "false"}>
							{visibleQualityItems.map((it) => {
								const pct =
									data.qualitySignals.total > 0
										? `${((it.value / data.qualitySignals.total) * 100).toFixed(1)}%`
										: "0.0%";
								return (
									<button
										key={it.key}
										type="button"
										className="ci-anom-item"
										data-link={it.key}
										data-hot={qualLink.hotId === it.key ? "true" : undefined}
										onPointerEnter={() => qualLink.enter(it.key)}
										onPointerLeave={qualLink.leaveItem}
										onFocus={() => qualLink.enter(it.key)}
										onBlur={qualLink.leaveItem}
									>
										<i className="ci-dot6 ci-leg-dot" style={{ background: it.color }} />
										<span className="ci-al">{it.label}</span>
										<span className="ci-av">{it.value}</span>
										<span className="ci-ap">{pct}</span>
									</button>
								);
							})}
						</div>
					</>
				)}
			</section>

			{/* RO0tn 全宽会话列表（无框细线流 + 20 项默认折叠 + WAAPI FLIP 排序补位） */}
			<section key={`${enterKey}-b5`} className="ci-block-10 ci-enter-band" style={staggerBandStyle(5)}>
				<div className="ci-sec-head" style={{ flexWrap: "wrap" }}>
					<div style={{ display: "inline-flex", alignItems: "center", gap: "8px" }}>
						<span className="ci-sec-title">会话</span>
						<span className="ci-count-pill">
							{searchQuery.trim()
								? `${filteredSessions.length} / ${data.sessions.length}`
								: data.sessions.length}
						</span>
					</div>
					<div style={{ display: "inline-flex", alignItems: "center", gap: "10px", flexWrap: "wrap" }}>
						<div className="ci-search-wrap">
							<span className="ci-search-ico" aria-hidden="true">
								<Search size={12} />
							</span>
							<input
								type="text"
								className="ci-search-input"
								placeholder="搜索标题、消息或模型"
								value={searchQuery}
								onChange={(ev) => {
									captureSessionPositions();
									setSearchQuery(ev.target.value);
								}}
							/>
							<button
								type="button"
								className="ci-search-clear"
								data-visible={searchQuery.length > 0 ? "true" : "false"}
								aria-label="清空搜索"
								onClick={() => {
									captureSessionPositions();
									setSearchQuery("");
								}}
							>
								<X size={12} aria-hidden="true" />
							</button>
						</div>
						<div className="ci-light-seg">
							<button
								type="button"
								className="ci-light-opt"
								data-active={sessionSort === "updated" ? "true" : "false"}
								onClick={() => {
									captureSessionPositions();
									setSessionSort("updated");
								}}
							>
								最近更新
							</button>
							<button
								type="button"
								className="ci-light-opt"
								data-active={sessionSort === "tokens" ? "true" : "false"}
								onClick={() => {
									captureSessionPositions();
									setSessionSort("tokens");
								}}
							>
								Tokens
							</button>
							<button
								type="button"
								className="ci-light-opt"
								data-active={sessionSort === "context" ? "true" : "false"}
								onClick={() => {
									captureSessionPositions();
									setSessionSort("context");
								}}
							>
								当前 Context
							</button>
						</div>
					</div>
				</div>
				<div className="ci-table-scroll">
					<div className="ci-sess-table-inner">
						<div className="ci-th">
							<span style={{ flex: 1 }}>标题 / 模型</span>
							<span className="ci-num-r" style={{ width: "172px", flexShrink: 0 }}>
								当前 Context
							</span>
							<span className="ci-num-r" style={{ width: "100px", flexShrink: 0 }}>
								Tokens
							</span>
							<span className="ci-num-r" style={{ width: "92px", flexShrink: 0 }}>
								API计费
							</span>
							<span className="ci-num-r" style={{ width: "84px", flexShrink: 0 }}>
								最近更新
							</span>
						</div>
						<div className="ci-div-full" />
						<div ref={sessRowsRef}>
							{filteredSessions.length === 0 ? (
								<div className="ci-sess-empty">暂无符合条件的会话</div>
							) : (
								<>
									{visibleSessions.map((s) => (
										<button
											key={s.id}
											type="button"
											className="ci-sess-row"
											data-sess-id={s.id}
											onClick={() => onOpenSessionDetail(s.id)}
										>
											<span
												style={{
													flex: 1,
													minWidth: 0,
													display: "flex",
													flexDirection: "column",
													gap: "2px",
												}}
											>
												<span className="ci-sess-title" title={s.title || "新对话"}>
													{s.title || "新对话"}
												</span>
												<span className="ci-sess-model" title={s.model}>
													{s.model}
												</span>
											</span>
											<span
												style={{
													width: "172px",
													flexShrink: 0,
													display: "flex",
													flexDirection: "column",
													alignItems: "flex-end",
													gap: "4px",
												}}
											>
												<span className="ci-secondary">
													{fmtTokens(s.currentContextTokens)} · {s.contextPercent.toFixed(1)}%
												</span>
												<span className="ci-ctx-trk">
													<i style={{ width: `${Math.min(100, Math.max(0, s.contextPercent))}%` }} />
												</span>
											</span>
											<span className="ci-num-r ci-primary" style={{ width: "100px", flexShrink: 0 }}>
												{fmtTokens(s.totalTokens)}
											</span>
											<span className="ci-num-r ci-secondary" style={{ width: "92px", flexShrink: 0 }}>
												{fmtCostInline(s.apiCost)}
											</span>
											<span className="ci-num-r ci-muted" style={{ width: "84px", flexShrink: 0 }}>
												{fmtRelativeTime(s.updatedAt)}
											</span>
										</button>
									))}
									<ListFoldRow
										expanded={expandAllSessionsList}
										totalCount={filteredSessions.length}
										onToggle={() => setExpandAllSessionsList((prev) => !prev)}
									/>
								</>
							)}
						</div>
					</div>
				</div>
			</section>
		</div>
	);
}
