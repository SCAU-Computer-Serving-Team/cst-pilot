import { ArrowUpRight, ChevronDown, ChevronRight, GitBranch, MessageSquare } from "lucide-react";
import { type CSSProperties, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link } from "react-router";
import type { ContextInsightsSessionDetail, InsightsSessionRow } from "../data/insights-api";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { DnaStrip, EvolutionChart, type EvoMode } from "./charts";
import { resolveDnaSourceStep } from "./evolution-helpers";
import {
	computeCapacityRuler,
	fmtBytes,
	fmtCostInline,
	fmtDeltaTokens,
	fmtDurationMs,
	fmtPercent,
	fmtTimeSegmentLabel,
	fmtTokens,
} from "./format";
import { DEFAULT_LIST_FOLD_LIMIT, InsightsSkeleton, ListFoldRow, staggerBandStyle, useGapBridgeLink } from "./shared";

type BreakdownView = "groups" | "dna";
type StepFilter = "all" | "compaction" | "anomaly" | "event";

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

const TIME_SEG_COLOR: Record<string, string> = {
	wait: "var(--insight-time-wait)",
	think: "var(--insight-time-think)",
	reply: "var(--insight-time-reply)",
	args: "var(--insight-time-args)",
	exec: "var(--insight-time-exec)",
	other: "var(--insight-time-other)",
};

interface SessionTabProps {
	sessions: InsightsSessionRow[];
	selectedSessionId: string | null;
	enterKey?: string;
	detail: ContextInsightsSessionDetail | null;
	loading: boolean;
	error: string | null;
	onSelectSession: (sessionId: string) => void;
	onSelectBranch: (leafId: string) => void;
}

export function SessionTab({
	sessions,
	selectedSessionId,
	enterKey = "init",
	detail,
	loading,
	error,
	onSelectSession,
	onSelectBranch,
}: SessionTabProps) {
	const [evoMode, setEvoMode] = useState<EvoMode>("total");
	const [breakdownView, setBreakdownView] = useState<BreakdownView>("groups");
	const [stepFilter, setStepFilter] = useState<StepFilter>("all");
	const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>({ system: true, hooks: true });
	const [expandedSteps, setExpandedSteps] = useState<Record<string, boolean>>({});
	const [expandedStepsScope, setExpandedStepsScope] = useState<string | null>(null);
	const [expandedDnaScope, setExpandedDnaScope] = useState<string | null>(null);
	const [expandedSessionToolsScope, setExpandedSessionToolsScope] = useState<string | null>(null);
	const capLink = useGapBridgeLink();
	const timeLink = useGapBridgeLink();

	// 会话 & 分支玻璃态下拉（每菜单独立计时器 + 打开批次号，避免旧关闭计时器关掉新菜单 M3-P1-08）
	const [sessMenuOpen, setSessMenuOpen] = useState(false);
	const [sessMenuClosing, setSessMenuClosing] = useState(false);
	const [leafMenuOpen, setLeafMenuOpen] = useState(false);
	const [leafMenuClosing, setLeafMenuClosing] = useState(false);
	const sessWrapRef = useRef<HTMLDivElement>(null);
	const sessBtnRef = useRef<HTMLButtonElement>(null);
	const sessMenuRef = useRef<HTMLDivElement>(null);
	const leafWrapRef = useRef<HTMLDivElement>(null);
	const leafBtnRef = useRef<HTMLButtonElement>(null);
	const leafMenuRef = useRef<HTMLDivElement>(null);
	useSmoothWheel(sessMenuRef);
	useSmoothWheel(leafMenuRef);
	const sessTimerRef = useRef<number | null>(null);
	const leafTimerRef = useRef<number | null>(null);
	const sessGenRef = useRef(0);
	const leafGenRef = useRef(0);

	const clearSessTimer = useCallback(() => {
		if (sessTimerRef.current != null) {
			window.clearTimeout(sessTimerRef.current);
			sessTimerRef.current = null;
		}
	}, []);

	const clearLeafTimer = useCallback(() => {
		if (leafTimerRef.current != null) {
			window.clearTimeout(leafTimerRef.current);
			leafTimerRef.current = null;
		}
	}, []);

	const closeSessMenu = useCallback(
		(restoreFocus = false) => {
			clearSessTimer();
			const gen = ++sessGenRef.current;
			const reducedMotion =
				typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
			if (reducedMotion || !sessMenuOpen) {
				setSessMenuOpen(false);
				setSessMenuClosing(false);
			} else {
				setSessMenuClosing(true);
				sessTimerRef.current = window.setTimeout(() => {
					sessTimerRef.current = null;
					if (sessGenRef.current !== gen) return;
					setSessMenuOpen(false);
					setSessMenuClosing(false);
				}, 150);
			}
			if (restoreFocus) sessBtnRef.current?.focus();
		},
		[clearSessTimer, sessMenuOpen],
	);

	const closeLeafMenu = useCallback(
		(restoreFocus = false) => {
			clearLeafTimer();
			const gen = ++leafGenRef.current;
			const reducedMotion =
				typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
			if (reducedMotion || !leafMenuOpen) {
				setLeafMenuOpen(false);
				setLeafMenuClosing(false);
			} else {
				setLeafMenuClosing(true);
				leafTimerRef.current = window.setTimeout(() => {
					leafTimerRef.current = null;
					if (leafGenRef.current !== gen) return;
					setLeafMenuOpen(false);
					setLeafMenuClosing(false);
				}, 150);
			}
			if (restoreFocus) leafBtnRef.current?.focus();
		},
		[clearLeafTimer, leafMenuOpen],
	);

	const openSessMenu = useCallback(() => {
		clearSessTimer();
		sessGenRef.current += 1;
		clearLeafTimer();
		leafGenRef.current += 1;
		setLeafMenuOpen(false);
		setLeafMenuClosing(false);
		setSessMenuClosing(false);
		setSessMenuOpen(true);
	}, [clearSessTimer, clearLeafTimer]);

	const openLeafMenu = useCallback(() => {
		clearLeafTimer();
		leafGenRef.current += 1;
		clearSessTimer();
		sessGenRef.current += 1;
		setSessMenuOpen(false);
		setSessMenuClosing(false);
		setLeafMenuClosing(false);
		setLeafMenuOpen(true);
	}, [clearSessTimer, clearLeafTimer]);

	useEffect(() => {
		return () => {
			clearSessTimer();
			clearLeafTimer();
		};
	}, [clearSessTimer, clearLeafTimer]);

	useEffect(() => {
		if (!sessMenuOpen && !leafMenuOpen) return;
		const onKey = (ev: KeyboardEvent) => {
			if (ev.key === "Escape") {
				if (leafMenuOpen && !leafMenuClosing) closeLeafMenu(true);
				else if (sessMenuOpen && !sessMenuClosing) closeSessMenu(true);
			}
		};
		const onDown = (ev: MouseEvent) => {
			const target = ev.target as Node;
			if (sessMenuOpen && !sessMenuClosing && sessWrapRef.current && !sessWrapRef.current.contains(target)) {
				closeSessMenu(false);
			}
			if (leafMenuOpen && !leafMenuClosing && leafWrapRef.current && !leafWrapRef.current.contains(target)) {
				closeLeafMenu(false);
			}
		};
		window.addEventListener("keydown", onKey);
		window.addEventListener("mousedown", onDown);
		return () => {
			window.removeEventListener("keydown", onKey);
			window.removeEventListener("mousedown", onDown);
		};
	}, [sessMenuOpen, sessMenuClosing, leafMenuOpen, leafMenuClosing, closeSessMenu, closeLeafMenu]);

	const [hoveredDna, setHoveredDna] = useState<number | null>(null);
	const handleDnaStripHover = useCallback(
		(idx: number | null) => {
			if (breakdownView === "dna") setHoveredDna(idx);
		},
		[breakdownView],
	);

	// 切换会话或实际叶节点时重置步骤筛选、行展开和悬停态，同时保留下拉触发器焦点（M4-P1-06）
	const detailScopeKey = detail ? `${detail.sessionId}|${detail.leafId ?? ""}` : "";
	const prevScopeRef = useRef<string>(detailScopeKey);
	useEffect(() => {
		if (prevScopeRef.current === detailScopeKey) return;
		prevScopeRef.current = detailScopeKey;
		setStepFilter("all");
		setExpandedSteps({});
		setHoveredDna(null);
		capLink.clearNow();
		timeLink.clearNow();
	}, [detailScopeKey, capLink.clearNow, timeLink.clearNow]);

	const stepCounts = useMemo(() => {
		const steps = detail?.steps ?? [];
		return {
			all: steps.length,
			compaction: steps.filter((s) => s.category === "compaction").length,
			anomaly: steps.filter((s) => s.category === "anomaly").length,
			event: steps.filter((s) => s.category === "event").length,
		};
	}, [detail?.steps]);

	useEffect(() => {
		if (stepCounts.event === 0) {
			setStepFilter((prev) => (prev === "event" ? "all" : prev));
		}
	}, [stepCounts.event]);

	const effectiveStepFilter: StepFilter = stepFilter === "event" && stepCounts.event === 0 ? "all" : stepFilter;

	const filteredSteps = useMemo(() => {
		const steps = detail?.steps ?? [];
		if (effectiveStepFilter === "all") return steps;
		return steps.filter((s) => s.category === effectiveStepFilter);
	}, [detail?.steps, effectiveStepFilter]);

	const capRuler = useMemo(() => (detail ? computeCapacityRuler(detail.capacity) : null), [detail]);

	const visibleBreakdownGroups = useMemo(
		() => (detail?.breakdownGroups ?? []).filter((g) => g.tokens > 0),
		[detail?.breakdownGroups],
	);
	const visibleTimeSegments = useMemo(
		() => (detail?.timeBreakdown.segments ?? []).filter((s) => s.durationMs > 0),
		[detail?.timeBreakdown.segments],
	);
	const stepsFoldScope = `${enterKey}|${effectiveStepFilter}`;
	const expandAllStepsList = expandedStepsScope === stepsFoldScope;
	const expandAllDnaList = expandedDnaScope === enterKey;
	const expandAllSessionToolsList = expandedSessionToolsScope === enterKey;

	const visibleSteps = useMemo(
		() => (expandAllStepsList ? filteredSteps : filteredSteps.slice(0, DEFAULT_LIST_FOLD_LIMIT)),
		[filteredSteps, expandAllStepsList],
	);
	const visibleDnaRows = useMemo(() => {
		const dna = detail?.dna ?? [];
		return expandAllDnaList ? dna : dna.slice(0, DEFAULT_LIST_FOLD_LIMIT);
	}, [detail?.dna, expandAllDnaList]);
	const visibleSessionTools = useMemo(() => {
		const tools = detail?.tools ?? [];
		return expandAllSessionToolsList ? tools : tools.slice(0, DEFAULT_LIST_FOLD_LIMIT);
	}, [detail?.tools, expandAllSessionToolsList]);

	const statusBadgeClass = (status: string): string => {
		if (
			status === "error" ||
			status === "failed" ||
			status === "compaction" ||
			status === "blocked" ||
			status === "worker_crash"
		) {
			return "ci-badge ci-badge-danger";
		}
		if (
			status === "length" ||
			status === "degraded" ||
			status === "truncated" ||
			status === "timeout" ||
			status === "timed_out"
		) {
			return "ci-badge ci-badge-warn";
		}
		return "ci-badge ci-badge-neutral";
	};

	const maxSessionToolCalls = useMemo(
		() => Math.max(1, ...(detail?.tools ?? []).map((t) => t.calls)),
		[detail?.tools],
	);

	const toolTotals = useMemo(
		() =>
			(detail?.tools ?? []).reduce(
				(acc, t) => ({
					calls: acc.calls + t.calls,
					totalMs: acc.totalMs + t.totalMs,
					resultBytes: acc.resultBytes + t.resultBytes,
					failures: acc.failures + t.failures,
					degraded: acc.degraded + t.degraded,
					truncated: acc.truncated + t.truncated,
				}),
				{ calls: 0, totalMs: 0, resultBytes: 0, failures: 0, degraded: 0, truncated: 0 },
			),
		[detail?.tools],
	);

	const activeSessIdx = useMemo(() => {
		if (!selectedSessionId) return -1;
		return sessions.findIndex((s) => s.id === selectedSessionId);
	}, [sessions, selectedSessionId]);

	const selectedTitle =
		(activeSessIdx >= 0 ? sessions[activeSessIdx]?.title : null) || detail?.title || selectedSessionId || "暂无会话";

	const activeBranch = useMemo(() => {
		if (!detail || detail.branches.length === 0) return null;
		return detail.branches.find((b) => b.leafId === detail.leafId) ?? detail.branches[0];
	}, [detail]);

	return (
		<div className="ci-tab-panel" data-page="session" data-testid="insights-session-tab">
			{/* DBTyn 会话控制与摘要 */}
			<section className="ci-block-22">
				<div className="ci-sec-head" style={{ flexWrap: "wrap" }}>
					<div className="ci-dd-wrap" ref={sessWrapRef}>
						<button
							ref={sessBtnRef}
							type="button"
							className="ci-dd-btn"
							data-open={sessMenuOpen && !sessMenuClosing ? "true" : "false"}
							aria-haspopup="listbox"
							aria-expanded={sessMenuOpen && !sessMenuClosing}
							onClick={() => {
								if (sessMenuOpen && !sessMenuClosing) {
									closeSessMenu(false);
								} else {
									openSessMenu();
								}
							}}
						>
							<span
								style={{ display: "inline-flex", color: "var(--text-secondary)", flexShrink: 0 }}
								aria-hidden="true"
							>
								<MessageSquare size={12} />
							</span>
							<span
								style={{
									fontWeight: 500,
									overflow: "hidden",
									textOverflow: "ellipsis",
									whiteSpace: "nowrap",
								}}
							>
								{selectedTitle}
							</span>
							{sessions.length > 0 && activeSessIdx >= 0 && (
								<span className="ci-muted ci-num" style={{ flexShrink: 0 }}>
									{activeSessIdx + 1} / {sessions.length}
								</span>
							)}
							<span
								className="ci-chev"
								style={{ color: "var(--text-secondary)", flexShrink: 0 }}
								aria-hidden="true"
							>
								<ChevronDown size={12} />
							</span>
						</button>
						{sessMenuOpen && (
							<div
								ref={sessMenuRef}
								className="ci-dd-menu"
								data-state={sessMenuClosing ? "closing" : "open"}
								role="listbox"
								aria-label="选择会话"
							>
								{sessions.length === 0 ? (
									<div className="ci-muted" style={{ padding: "8px 10px" }}>
										暂无会话
									</div>
								) : (
									sessions.map((s) => (
										<button
											key={s.id}
											type="button"
											className="ci-dd-opt"
											role="option"
											aria-selected={s.id === selectedSessionId}
											data-selected={s.id === selectedSessionId ? "true" : "false"}
											onClick={() => {
												onSelectSession(s.id);
												closeSessMenu(true);
											}}
										>
											<span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
												{s.title || "新对话"}
											</span>
											<span className="ci-muted ci-mono" style={{ fontSize: "13px", flexShrink: 0 }}>
												{fmtTokens(s.totalTokens)}
											</span>
										</button>
									))
								)}
							</div>
						)}
					</div>

					<div style={{ display: "inline-flex", alignItems: "center", gap: "8px" }}>
						{detail && detail.branches.length > 0 && activeBranch && (
							<div className="ci-dd-wrap" ref={leafWrapRef}>
								<button
									ref={leafBtnRef}
									type="button"
									className="ci-dd-btn ci-dd-btn-outline"
									data-open={leafMenuOpen && !leafMenuClosing ? "true" : "false"}
									aria-haspopup="listbox"
									aria-expanded={leafMenuOpen && !leafMenuClosing}
									onClick={() => {
										if (leafMenuOpen && !leafMenuClosing) {
											closeLeafMenu(false);
										} else {
											openLeafMenu();
										}
									}}
								>
									<span style={{ display: "inline-flex", color: "var(--text-secondary)" }} aria-hidden="true">
										<GitBranch size={12} />
									</span>
									<span className="ci-num">叶 #{activeBranch.leafIndex}</span>
									<span className="ci-chev" aria-hidden="true">
										<ChevronDown size={12} />
									</span>
								</button>
								{leafMenuOpen && (
									<div
										ref={leafMenuRef}
										className="ci-dd-menu"
										data-align="right"
										data-state={leafMenuClosing ? "closing" : "open"}
										role="listbox"
										aria-label="选择分支"
									>
										{detail.branches.map((br) => (
											<button
												key={br.leafId}
												type="button"
												className="ci-dd-opt"
												role="option"
												aria-selected={br.leafId === detail.leafId}
												data-selected={br.leafId === detail.leafId ? "true" : "false"}
												onClick={() => {
													onSelectBranch(br.leafId);
													closeLeafMenu(true);
												}}
											>
												<span>叶 #{br.leafIndex}</span>
												<span className="ci-muted" style={{ fontSize: "13px" }}>
													{br.label}
												</span>
											</button>
										))}
									</div>
								)}
							</div>
						)}
						{selectedSessionId && (
							<Link to={`/s/${encodeURIComponent(selectedSessionId)}`} viewTransition className="ci-primary-btn">
								<span>打开对话</span>
								<span className="ci-ext-ico" aria-hidden="true">
									<ArrowUpRight size={13} />
								</span>
							</Link>
						)}
					</div>
				</div>

				{loading && !detail && <InsightsSkeleton topic="session" />}
				{error && <div className="ci-danger">{error}</div>}

				{detail && (
					<div key={`${enterKey}-s0`} className="ci-block-14 ci-enter-band" style={staggerBandStyle(0)}>
						{/* KBnom 容量标尺（左已用 + 中透明空闲 + 右压缩/输出预留；0 值默认隐藏 + 段悬停提示） */}
						<div className="ci-sec-head ci-sec-head-end">
							<div style={{ display: "flex", alignItems: "flex-end", gap: "10px" }}>
								<span className="ci-kpi-val">{fmtTokens(detail.capacity.currentTokens)}</span>
								<span className="ci-secondary ci-num">
									/ {fmtTokens(detail.capacity.contextWindow)} · {detail.capacity.percent.toFixed(1)}%
								</span>
							</div>
							<span className="ci-mono ci-muted">
								{detail.model} ({detail.thinkingLevel}) · {detail.provider}
							</span>
						</div>

						{capRuler && (
							<div
								className="ci-link-box ci-block-14"
								data-hot={capLink.hotId ?? undefined}
								onPointerLeave={capLink.clearNow}
							>
								<div className="ci-seg-strip ci-seg-10">
									{capRuler.usedSegments.map((it) => (
										<span
											key={it.key}
											data-link={it.key}
											data-hot={capLink.hotId === it.key ? "true" : undefined}
											title={`${it.label} · ${fmtTokens(it.tokens)}`}
											style={{ flex: it.weight, background: it.color }}
											onPointerEnter={() => capLink.enter(it.key)}
											onPointerLeave={capLink.leaveItem}
										/>
									))}
									{capRuler.freeTokens > 0 && (
										<span
											title={`空闲 · ${fmtTokens(capRuler.freeTokens)}`}
											style={{ flex: capRuler.freeTokens, background: "transparent" }}
										/>
									)}
									{capRuler.reserveSegments.map((it) => (
										<span
											key={it.key}
											data-link={it.key}
											data-hot={capLink.hotId === it.key ? "true" : undefined}
											title={`${it.label} · ${fmtTokens(it.tokens)}${it.clamped ? "（超出余量）" : ""}`}
											style={{ flex: it.weight, background: it.color }}
											onPointerEnter={() => capLink.enter(it.key)}
											onPointerLeave={capLink.leaveItem}
										/>
									))}
								</div>
								{capRuler.legendItems.length > 0 && (
									<div
										className="ci-cap-leg"
										data-cols={String(Math.min(4, Math.max(1, capRuler.legendItems.length)))}
									>
										{capRuler.legendItems.map((it) => (
											<button
												key={it.key}
												type="button"
												className={`ci-cap-li ${it.reserve ? "ci-cap-li-res" : ""}`}
												data-link={it.key}
												data-hot={capLink.hotId === it.key ? "true" : undefined}
												onPointerEnter={() => capLink.enter(it.key)}
												onPointerLeave={capLink.leaveItem}
												onFocus={() => capLink.enter(it.key)}
												onBlur={capLink.leaveItem}
											>
												<i
													className={`${it.reserve ? "ci-sw-res" : "ci-dot6"} ci-leg-dot`}
													style={{ background: it.color }}
												/>
												<span>
													{it.label} {fmtTokens(it.tokens)}
												</span>
											</button>
										))}
									</div>
								)}
							</div>
						)}

						{/* 5 格竖分隔线 KPI */}
						<div className="ci-kpi-5">
							<div className="ci-kpi-c">
								<span className="ci-kpi-lbl-muted">累计 Token</span>
								<span className="ci-kpi-val-20">{fmtTokens(detail.kpi.totalTokens)}</span>
							</div>
							<div className="ci-kpi-vdiv-41" />
							<div className="ci-kpi-c">
								<span className="ci-kpi-lbl-muted">缓存命中</span>
								<span
									className={`ci-kpi-val-20 ${
										detail.kpi.cacheHitRate != null && detail.kpi.cacheHitRate >= 0.5 ? "ci-ok" : ""
									}`}
								>
									{fmtPercent(detail.kpi.cacheHitRate)}
								</span>
							</div>
							<div className="ci-kpi-vdiv-41" />
							<div className="ci-kpi-c">
								<span className="ci-kpi-lbl-muted">活跃耗时</span>
								<span className="ci-kpi-val-20">{fmtDurationMs(detail.kpi.activeDurationMs)}</span>
							</div>
							<div className="ci-kpi-vdiv-41" />
							<div className="ci-kpi-c">
								<span className="ci-kpi-lbl-muted">工具调用</span>
								<span className="ci-kpi-val-20">{detail.kpi.toolCalls}</span>
							</div>
							<div className="ci-kpi-vdiv-41" />
							<div className="ci-kpi-c">
								<span className="ci-kpi-lbl-muted">API计费</span>
								<span className="ci-kpi-val-20">{fmtCostInline(detail.kpi.apiCost)}</span>
							</div>
						</div>

						{detail.cstoa.used && (
							<div>
								<div className="ci-div-full" />
								<div
									className="ci-num"
									style={{
										display: "flex",
										alignItems: "center",
										height: "38px",
										paddingTop: "12px",
										gap: "24px",
									}}
								>
									<span style={{ display: "inline-flex", alignItems: "center", gap: "8px" }}>
										<i className="ci-dot6" style={{ background: "var(--accent-solid)" }} />
										<span className="ci-secondary">CSTOA 积分</span>
									</span>
									<span style={{ width: "1px", height: "11px", background: "var(--border-subtle)" }} />
									<span style={{ display: "inline-flex", alignItems: "center", gap: "8px" }}>
										<span className="ci-muted">消耗</span>
										<span className="ci-primary">{detail.cstoa.totalPoints.toLocaleString("en-US")}</span>
									</span>
								</div>
							</div>
						)}
					</div>
				)}
			</section>

			{detail && (
				<>
					{/* tYAuY 板块 01 · 上下文 */}
					<section key={`${enterKey}-s1`} className="ci-block-20 ci-enter-band" style={staggerBandStyle(1)}>
						<div className="ci-chapter-head">
							<span className="ci-sec-title">上下文</span>
							<div className="ci-chapter-line" />
						</div>

						{/* rPv6H / OegnX 上下文演进（同组 DOM clip-path 连续变形 总量 ↔ Delta） */}
						<div className="ci-block-12">
							<div className="ci-sec-head">
								<span className="ci-sec-sub">上下文演进</span>
								<div className="ci-light-seg">
									<button
										type="button"
										className="ci-light-opt"
										data-active={evoMode === "total" ? "true" : "false"}
										aria-pressed={evoMode === "total"}
										onClick={() => setEvoMode("total")}
									>
										总量
									</button>
									<button
										type="button"
										className="ci-light-opt"
										data-active={evoMode === "delta" ? "true" : "false"}
										aria-pressed={evoMode === "delta"}
										onClick={() => setEvoMode("delta")}
									>
										Delta
									</button>
								</div>
							</div>

							<EvolutionChart
								evolution={detail.evolution}
								mode={evoMode}
								dna={detail.dna}
								breakdown={detail.capacity.breakdown}
							/>
						</div>

						{/* Vbth8 / TZjWL 上下文构成明细（折叠态 8px DNA 条 ↔ DNA 顺序平铺态 18px 色带 + 卡片流） */}
						<div className="ci-block-12 ci-sub-pt20">
							<div className="ci-sec-head">
								<div className="ci-dna-head-left">
									<span className="ci-sec-sub">上下文构成明细</span>
									{breakdownView === "dna" && (
										<span className="ci-dna-status-badge ci-num">
											DNA 平铺已启用 · 共 {detail.dna.length} 项
										</span>
									)}
								</div>
								<div className="ci-light-seg">
									<button
										type="button"
										className="ci-light-opt"
										data-active={breakdownView === "groups" ? "true" : "false"}
										aria-pressed={breakdownView === "groups"}
										onClick={() => setBreakdownView("groups")}
									>
										分类折叠
									</button>
									<button
										type="button"
										className="ci-light-opt"
										data-active={breakdownView === "dna" ? "true" : "false"}
										aria-pressed={breakdownView === "dna"}
										onClick={() => setBreakdownView("dna")}
									>
										DNA 顺序
									</button>
								</div>
							</div>

							<DnaStrip
								dna={detail.dna}
								expanded={breakdownView === "dna"}
								externalHotIndex={breakdownView === "dna" ? hoveredDna : null}
								onHoverChange={handleDnaStripHover}
							/>

							<div key={breakdownView} className="ci-scoped-swap">
								{breakdownView === "groups" ? (
									<div>
										{visibleBreakdownGroups.length === 0 ? (
											<div className="ci-muted" style={{ padding: "8px 0" }}>
												暂无非零上下文构成
											</div>
										) : (
											visibleBreakdownGroups.map((group) => {
												const hasItems = group.items.length > 0;
												const isOpen = hasItems && Boolean(expandedGroups[group.key]);
												const toggle = () => {
													if (hasItems) {
														setExpandedGroups((prev) => ({ ...prev, [group.key]: !prev[group.key] }));
													}
												};
												return (
													<div
														key={group.key}
														className="ci-acc-item"
														data-open={isOpen ? "true" : "false"}
													>
														<div className="ci-acc-top">
															<div className="ci-rail-col" onClick={toggle} aria-hidden="true">
																<div className="ci-rail-sp-14" />
																<span className="ci-rail-ic" style={{ opacity: hasItems ? 1 : 0 }}>
																	<ChevronRight size={12} />
																</span>
																{hasItems && <div className="ci-rail-v" />}
															</div>
															<div className="ci-acc-right">
																<button
																	type="button"
																	className="ci-acc-hit"
																	aria-expanded={hasItems ? isOpen : undefined}
																	style={{
																		height: "40px",
																		paddingLeft: "8px",
																		justifyContent: "space-between",
																	}}
																	onClick={toggle}
																>
																	<span
																		style={{
																			display: "inline-flex",
																			alignItems: "center",
																			gap: "8px",
																		}}
																	>
																		<i
																			className="ci-sq8"
																			style={{
																				background:
																					DNA_COLOR[group.key] ?? "var(--insight-cat-dialog)",
																			}}
																		/>
																		<span className="ci-primary">{group.label}</span>
																	</span>
																	<span
																		style={{
																			display: "inline-flex",
																			alignItems: "center",
																			gap: "12px",
																		}}
																	>
																		<span
																			className={`ci-num-r ${
																				group.deltaTokens != null && group.deltaTokens < 0
																					? "ci-ok"
																					: "ci-secondary"
																			}`}
																			style={{ width: "64px" }}
																		>
																			{fmtDeltaTokens(group.deltaTokens)}
																		</span>
																		<span className="ci-num-r ci-primary" style={{ width: "56px" }}>
																			{fmtTokens(group.tokens)}
																		</span>
																		<span className="ci-num-r ci-muted" style={{ width: "52px" }}>
																			{group.share.toFixed(1)}%
																		</span>
																	</span>
																</button>
																{hasItems && (
																	<div className="ci-row-body">
																		<div className="ci-row-body-clip">
																			<div
																				style={{
																					padding: "4px 0 12px 8px",
																					display: "flex",
																					flexDirection: "column",
																					gap: "4px",
																				}}
																			>
																				{(() => {
																					const seen = new Map<string, number>();
																					return group.items.map((item) => {
																						const base = `${group.key}|${item.label}|${item.detail}|${item.tokens}`;
																						const occ = (seen.get(base) ?? 0) + 1;
																						seen.set(base, occ);
																						const isSkillRow = item.label
																							.trim()
																							.startsWith("+ skills");
																						return (
																							<div
																								key={`${base}#${occ}`}
																								className="ci-num"
																								style={{
																									display: "flex",
																									alignItems: "center",
																									justifyContent: "space-between",
																									gap: "12px",
																									height: "28px",
																								}}
																							>
																								<span
																									style={{
																										display: "inline-flex",
																										alignItems: "center",
																										gap: "8px",
																										minWidth: 0,
																										flex: 1,
																									}}
																								>
																									<span
																										className={`ci-mono ${isSkillRow ? "ci-ok" : "ci-primary"}`}
																										style={{ flexShrink: 0 }}
																									>
																										{item.label}
																									</span>
																									{item.detail && (
																										<span
																											className="ci-muted"
																											style={{
																												overflow: "hidden",
																												textOverflow: "ellipsis",
																												whiteSpace: "nowrap",
																											}}
																										>
																											{item.detail}
																										</span>
																									)}
																								</span>
																								<span
																									className={
																										isSkillRow ? "ci-ok" : "ci-secondary"
																									}
																									style={{ flexShrink: 0 }}
																								>
																									{isSkillRow
																										? "+"
																										: item.estimated
																											? "≈"
																											: ""}
																									{fmtTokens(item.tokens)}
																								</span>
																							</div>
																						);
																					});
																				})()}
																			</div>
																		</div>
																	</div>
																)}
															</div>
														</div>
														<div className="ci-div-x6" />
													</div>
												);
											})
										)}
									</div>
								) : (
									<div className="ci-dna-seq-list">
										{visibleDnaRows.map((seg) => {
											const catColor = DNA_COLOR[seg.category] ?? "var(--insight-bar-2)";
											const catLabel = seg.categoryLabel || seg.label;
											const summary =
												seg.label && seg.label !== catLabel
													? seg.preview
														? `${seg.label} · ${seg.preview}`
														: seg.label
													: seg.preview || seg.label;
											const sourceStep = resolveDnaSourceStep(seg, detail.evolution);
											return (
												<div
													key={seg.index}
													className="ci-dna-seq-row"
													data-hot={hoveredDna === seg.index ? "true" : undefined}
													style={
														{
															opacity: hoveredDna !== null && hoveredDna !== seg.index ? 0.42 : 1,
															"--dna-color": catColor,
														} as CSSProperties
													}
													onPointerEnter={() => setHoveredDna(seg.index)}
													onPointerLeave={() => setHoveredDna(null)}
												>
													<span className="ci-dna-seq-idx ci-mono">
														#{String(seg.index).padStart(2, "0")}
													</span>
													<span className="ci-dna-seq-cat">{catLabel}</span>
													<span className="ci-dna-seq-preview">{summary}</span>
													<span className="ci-dna-seq-step ci-num">{sourceStep}</span>
													<span className="ci-dna-seq-tok ci-num">
														{seg.estimated ? "≈" : ""}
														{fmtTokens(seg.tokens)}
													</span>
												</div>
											);
										})}
										<ListFoldRow
											expanded={expandAllDnaList}
											totalCount={detail.dna.length}
											onToggle={() => setExpandedDnaScope((prev) => (prev === enterKey ? null : enterKey))}
										/>
									</div>
								)}
							</div>
						</div>
					</section>

					{/* wwjsz 板块 02 · 时间 */}
					<section
						key={`${enterKey}-s2`}
						className="ci-block-20 ci-chapter-pt8 ci-enter-band"
						style={staggerBandStyle(2)}
					>
						<div className="ci-chapter-head">
							<span className="ci-sec-title">时间</span>
							<div className="ci-chapter-line" />
						</div>

						{/* NV6cj 耗时构成（0ms 默认隐藏 + 1/双列平衡自适应布局 + 48ms 桥接联动） */}
						<div
							className="ci-block-12 ci-link-box"
							data-hot={timeLink.hotId ?? undefined}
							onPointerLeave={timeLink.clearNow}
						>
							<div className="ci-sec-head">
								<span className="ci-sec-sub">耗时构成</span>
								{detail.timeBreakdown.avgOutputTokPerSec != null && (
									<span className="ci-muted ci-num">
										平均输出 {detail.timeBreakdown.avgOutputTokPerSec.toFixed(0)} tok/s
									</span>
								)}
							</div>
							<div className="ci-seg-strip ci-seg-8">
								{visibleTimeSegments.length > 0 ? (
									visibleTimeSegments.map((s) => (
										<span
											key={s.key}
											data-link={s.key}
											data-hot={timeLink.hotId === s.key ? "true" : undefined}
											title={`${fmtTimeSegmentLabel(s.key, s.label)} · ${fmtDurationMs(s.durationMs)}`}
											style={{
												flex: s.durationMs,
												background: TIME_SEG_COLOR[s.key] ?? "var(--insight-time-other)",
											}}
											onPointerEnter={() => timeLink.enter(s.key)}
											onPointerLeave={timeLink.leaveItem}
										/>
									))
								) : (
									<span style={{ flex: 1, background: "var(--bg-surface)" }} />
								)}
							</div>
							{visibleTimeSegments.length === 0 ? (
								<div className="ci-muted">暂无耗时数据</div>
							) : visibleTimeSegments.length === 1 ? (
								<div className="ci-time-single">
									{visibleTimeSegments.map((s) => (
										<div
											key={s.key}
											className="ci-kv-24"
											data-link={s.key}
											data-hot={timeLink.hotId === s.key ? "true" : undefined}
											onPointerEnter={() => timeLink.enter(s.key)}
											onPointerLeave={timeLink.leaveItem}
										>
											<span className="ci-kv-l8" style={{ color: "var(--text-primary)" }}>
												<i
													className="ci-dot7 ci-leg-dot"
													style={{
														background: TIME_SEG_COLOR[s.key] ?? "var(--insight-time-other)",
													}}
												/>
												<span>{fmtTimeSegmentLabel(s.key, s.label)}</span>
											</span>
											<span className="ci-kv-r12">
												<span className="ci-muted" style={{ width: "60px", textAlign: "right" }}>
													{s.count && s.count > 0 ? `${s.count} 次` : "—"}
												</span>
												<span className="ci-primary" style={{ width: "72px", textAlign: "right" }}>
													{fmtDurationMs(s.durationMs)}
												</span>
												<span className="ci-secondary" style={{ width: "56px", textAlign: "right" }}>
													{s.share.toFixed(1)}%
												</span>
											</span>
										</div>
									))}
								</div>
							) : (
								(() => {
									const mid = Math.ceil(visibleTimeSegments.length / 2);
									return (
										<div className="ci-dual-36">
											{[
												{ id: "left", segs: visibleTimeSegments.slice(0, mid) },
												{ id: "right", segs: visibleTimeSegments.slice(mid) },
											].map(({ id: colId, segs: colSegs }) => (
												<div key={colId}>
													{colSegs.map((s) => (
														<div
															key={s.key}
															className="ci-kv-24"
															data-link={s.key}
															data-hot={timeLink.hotId === s.key ? "true" : undefined}
															onPointerEnter={() => timeLink.enter(s.key)}
															onPointerLeave={timeLink.leaveItem}
														>
															<span className="ci-kv-l8" style={{ color: "var(--text-primary)" }}>
																<i
																	className="ci-dot7 ci-leg-dot"
																	style={{
																		background: TIME_SEG_COLOR[s.key] ?? "var(--insight-time-other)",
																	}}
																/>
																<span>{fmtTimeSegmentLabel(s.key, s.label)}</span>
															</span>
															<span className="ci-kv-r12">
																<span
																	className="ci-muted"
																	style={{ width: "60px", textAlign: "right" }}
																>
																	{s.count && s.count > 0 ? `${s.count} 次` : "—"}
																</span>
																<span
																	className="ci-primary"
																	style={{ width: "72px", textAlign: "right" }}
																>
																	{fmtDurationMs(s.durationMs)}
																</span>
																<span
																	className="ci-secondary"
																	style={{ width: "56px", textAlign: "right" }}
																>
																	{s.share.toFixed(1)}%
																</span>
															</span>
														</div>
													))}
												</div>
											))}
										</div>
									);
								})()
							)}
							{visibleTimeSegments.length > 0 && (
								<div className="ci-kv-tot28">
									<span>共计</span>
									<span className="ci-kv-r12">
										<span>{fmtDurationMs(detail.timeBreakdown.totalMs)}</span>
										<span className="ci-muted" style={{ width: "56px", textAlign: "right", fontWeight: 400 }}>
											100.0%
										</span>
									</span>
								</div>
							)}
						</div>

						{/* a3kn7r 逐轮步骤记录（L 型导轨快关慢开 + 20 项默认折叠 + 4px 6 色耗时分段条） */}
						<div className="ci-block-10 ci-sub-pt20">
							<div className="ci-sec-head" style={{ flexWrap: "wrap" }}>
								<span className="ci-sec-sub">逐轮步骤记录</span>
								<div className="ci-light-seg">
									<button
										type="button"
										className="ci-light-opt"
										data-active={effectiveStepFilter === "all" ? "true" : "false"}
										onClick={() => setStepFilter("all")}
									>
										全部 {stepCounts.all}
									</button>
									<button
										type="button"
										className="ci-light-opt"
										data-active={effectiveStepFilter === "compaction" ? "true" : "false"}
										onClick={() => setStepFilter("compaction")}
									>
										压缩 {stepCounts.compaction}
									</button>
									<button
										type="button"
										className="ci-light-opt"
										data-active={effectiveStepFilter === "anomaly" ? "true" : "false"}
										onClick={() => setStepFilter("anomaly")}
									>
										异常 {stepCounts.anomaly}
									</button>
									{stepCounts.event > 0 && (
										<button
											type="button"
											className="ci-light-opt"
											data-active={effectiveStepFilter === "event" ? "true" : "false"}
											onClick={() => setStepFilter("event")}
										>
											事件 {stepCounts.event}
										</button>
									)}
								</div>
							</div>
							<div key={effectiveStepFilter} className="ci-scoped-swap">
								{visibleSteps.map((st, idx) => {
									const isOpen = Boolean(expandedSteps[st.entryId]);
									const isLast = idx === visibleSteps.length - 1;
									const toggle = () =>
										setExpandedSteps((prev) => ({ ...prev, [st.entryId]: !prev[st.entryId] }));
									const execMs = st.subCalls.reduce((s, c) => s + (c.durationMs ?? 0), 0);
									const modelKnownMs =
										(st.thinkingMs ?? 0) + (st.ttftMs ?? 0) + (st.replyMs ?? 0) + (st.toolArgsMs ?? 0);
									const otherMs = st.durationMs != null ? Math.max(0, st.durationMs - modelKnownMs) : 0;
									const stepTotalMs =
										st.durationMs != null ? st.durationMs + execMs : execMs > 0 ? execMs : null;
									const stepTimeParts = [
										{ k: "think", label: "思考", ms: st.thinkingMs ?? 0, color: "var(--insight-time-think)" },
										{ k: "wait", label: "等待", ms: st.ttftMs ?? 0, color: "var(--insight-time-wait)" },
										{ k: "reply", label: "回复", ms: st.replyMs ?? 0, color: "var(--insight-time-reply)" },
										{ k: "args", label: "参数", ms: st.toolArgsMs ?? 0, color: "var(--insight-time-args)" },
										{ k: "exec", label: "执行", ms: execMs, color: "var(--insight-time-exec)" },
										{ k: "other", label: "其他", ms: otherMs, color: "var(--insight-time-other)" },
									].filter((p) => p.ms > 0);

									const isCompactionStep = st.category === "compaction";
									const totalInputTokens =
										st.totalInputTokens ??
										(!isCompactionStep && st.inputTokens != null
											? st.inputTokens + (st.cacheReadTokens ?? 0) + (st.cacheWriteTokens ?? 0)
											: null);
									const cacheHitRatio =
										st.cacheHitRate ??
										(totalInputTokens != null && totalInputTokens > 0 && st.cacheReadTokens != null
											? st.cacheReadTokens / totalInputTokens
											: null);
									const cacheHitPct =
										cacheHitRatio != null && Number.isFinite(cacheHitRatio)
											? `${(Math.max(0, Math.min(1, cacheHitRatio)) * 100).toFixed(1)}%`
											: null;

									return (
										<div key={st.entryId} className="ci-acc-item" data-open={isOpen ? "true" : "false"}>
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
														className="ci-acc-hit"
														aria-expanded={isOpen}
														style={{
															height: "42px",
															paddingLeft: "10px",
															justifyContent: "space-between",
															gap: "12px",
														}}
														onClick={toggle}
													>
														<span
															style={{
																display: "inline-flex",
																alignItems: "center",
																gap: "10px",
																minWidth: 0,
															}}
														>
															<span className="ci-muted" style={{ flexShrink: 0 }}>
																#{String(st.stepNumber).padStart(2, "0")}
															</span>
															<span
																className="ci-primary"
																style={{
																	overflow: "hidden",
																	textOverflow: "ellipsis",
																	whiteSpace: "nowrap",
																}}
															>
																{st.title}
															</span>
															<span className={statusBadgeClass(st.status)}>{st.statusLabel}</span>
														</span>
														<span className="ci-step-meta">
															{st.statusDetail && (
																<span
																	title={st.statusDetail}
																	className={`ci-mono ci-step-detail ${
																		st.status === "compaction" ||
																		st.status === "blocked" ||
																		st.status === "error"
																			? "ci-danger"
																			: "ci-secondary"
																	}`}
																>
																	{st.statusDetail}
																</span>
															)}
															<span
																className="ci-num-r ci-muted"
																style={{ width: "60px", flexShrink: 0 }}
															>
																{stepTotalMs != null ? fmtDurationMs(stepTotalMs) : "—"}
															</span>
														</span>
													</button>
													<div className="ci-row-body">
														<div className="ci-row-body-clip">
															<div
																style={{
																	padding: "6px 0 14px 10px",
																	display: "flex",
																	flexDirection: "column",
																	gap: "10px",
																}}
															>
																{stepTimeParts.length > 0 && (
																	<div
																		style={{
																			display: "flex",
																			alignItems: "flex-start",
																			gap: "12px",
																			padding: "2px 0",
																		}}
																	>
																		<span
																			className="ci-muted"
																			style={{ width: "56px", flexShrink: 0 }}
																		>
																			耗时
																		</span>
																		<div
																			style={{
																				flex: 1,
																				display: "flex",
																				flexDirection: "column",
																				gap: "8px",
																				minWidth: 0,
																			}}
																		>
																			<div className="ci-seg-strip ci-seg-4">
																				{stepTimeParts.map((p) => (
																					<span
																						key={p.k}
																						style={{ flex: p.ms, background: p.color }}
																					/>
																				))}
																			</div>
																			<div
																				className="ci-num"
																				style={{
																					display: "flex",
																					alignItems: "center",
																					gap: "18px",
																					flexWrap: "wrap",
																				}}
																			>
																				{stepTimeParts.map((p) => (
																					<span
																						key={p.k}
																						style={{
																							display: "inline-flex",
																							alignItems: "center",
																							gap: "6px",
																						}}
																					>
																						<i
																							className="ci-dot6"
																							style={{ background: p.color }}
																						/>
																						<span className="ci-secondary">{p.label}</span>
																						<span className="ci-primary">
																							{fmtDurationMs(p.ms)}
																						</span>
																					</span>
																				))}
																			</div>
																		</div>
																	</div>
																)}

																{st.statusDetail && (
																	<div
																		style={{
																			display: "flex",
																			alignItems: "flex-start",
																			gap: "12px",
																		}}
																	>
																		<span
																			className="ci-muted"
																			style={{ width: "56px", flexShrink: 0 }}
																		>
																			详情
																		</span>
																		<span
																			className={`ci-mono ${
																				st.status === "compaction" ||
																				st.status === "blocked" ||
																				st.status === "error"
																					? "ci-danger"
																					: "ci-secondary"
																			}`}
																			style={{
																				flex: 1,
																				minWidth: 0,
																				wordBreak: "break-word",
																			}}
																		>
																			{st.statusDetail}
																		</span>
																	</div>
																)}

																{(st.contextTokens != null ||
																	totalInputTokens != null ||
																	st.outputTokens != null) && (
																	<div
																		className="ci-num"
																		style={{
																			display: "flex",
																			alignItems: "center",
																			gap: "12px",
																			minHeight: "22px",
																		}}
																	>
																		<span
																			className="ci-muted"
																			style={{ width: "56px", flexShrink: 0 }}
																		>
																			上下文
																		</span>
																		<span
																			style={{
																				display: "inline-flex",
																				flexWrap: "wrap",
																				gap: "24px",
																			}}
																		>
																			{isCompactionStep ? (
																				st.contextTokens != null && (
																					<span style={{ display: "inline-flex", gap: "6px" }}>
																						<span className="ci-secondary">压缩后</span>
																						<span className="ci-primary">
																							{fmtTokens(st.contextTokens)}
																						</span>
																					</span>
																				)
																			) : (
																				<>
																					{totalInputTokens != null && (
																						<span style={{ display: "inline-flex", gap: "6px" }}>
																							<span className="ci-secondary">输入</span>
																							<span className="ci-primary">
																								{fmtTokens(totalInputTokens)}
																							</span>
																						</span>
																					)}
																					{st.outputTokens != null && (
																						<span style={{ display: "inline-flex", gap: "6px" }}>
																							<span className="ci-secondary">输出</span>
																							<span className="ci-primary">
																								{fmtTokens(st.outputTokens)}
																							</span>
																						</span>
																					)}
																					{st.contextTokens != null && (
																						<span style={{ display: "inline-flex", gap: "6px" }}>
																							<span className="ci-secondary">上下文占用</span>
																							<span className="ci-primary">
																								{fmtTokens(st.contextTokens)}
																							</span>
																						</span>
																					)}
																					{cacheHitPct && (
																						<span style={{ display: "inline-flex", gap: "6px" }}>
																							<span className="ci-secondary">命中</span>
																							<span className="ci-ok">{cacheHitPct}</span>
																						</span>
																					)}
																				</>
																			)}
																		</span>
																	</div>
																)}

																{st.subCalls.length > 0 && (
																	<div
																		className="ci-num"
																		style={{ display: "flex", alignItems: "flex-start", gap: "12px" }}
																	>
																		<span
																			className="ci-muted"
																			style={{ width: "56px", flexShrink: 0 }}
																		>
																			子调用
																		</span>
																		<div
																			style={{
																				flex: 1,
																				minWidth: 0,
																				display: "flex",
																				flexDirection: "column",
																				gap: "4px",
																			}}
																		>
																			{(() => {
																				const seen = new Map<string, number>();
																				return st.subCalls.map((sc) => {
																					const base = `${st.entryId}|${sc.name}|${sc.scope ?? ""}|${sc.status}|${sc.durationMs ?? ""}`;
																					const occ = (seen.get(base) ?? 0) + 1;
																					seen.set(base, occ);
																					const isErr =
																						sc.status === "error" ||
																						sc.status === "failed" ||
																						sc.status === "blocked";
																					const isWarn =
																						sc.status === "degraded" ||
																						sc.status === "truncated" ||
																						sc.status === "timeout";
																					const dotColor = isErr
																						? "var(--status-danger)"
																						: isWarn
																							? "var(--status-warning)"
																							: "var(--status-success)";
																					const stTextCls = isErr
																						? "ci-danger"
																						: isWarn
																							? "ci-warn"
																							: "ci-secondary";
																					const nestedSeen = new Map<string, number>();
																					return (
																						<div key={`${base}#${occ}`}>
																							<div
																								style={{
																									display: "flex",
																									alignItems: "center",
																									justifyContent: "space-between",
																									height: "26px",
																									gap: "12px",
																								}}
																							>
																								<span
																									style={{
																										display: "inline-flex",
																										alignItems: "center",
																										gap: "8px",
																										minWidth: 0,
																									}}
																								>
																									<i
																										className="ci-dot5"
																										style={{ background: dotColor }}
																									/>
																									<span className="ci-mono ci-primary">
																										{sc.name}
																									</span>
																									{sc.scope && (
																										<span
																											className="ci-mono ci-muted"
																											style={{
																												overflow: "hidden",
																												textOverflow: "ellipsis",
																												whiteSpace: "nowrap",
																											}}
																										>
																											{sc.scope}
																										</span>
																									)}
																								</span>
																								<span
																									style={{
																										display: "inline-flex",
																										alignItems: "center",
																										gap: "16px",
																										flexShrink: 0,
																									}}
																								>
																									<span
																										className="ci-num-r ci-secondary"
																										style={{ width: "60px" }}
																									>
																										{sc.durationMs != null
																											? fmtDurationMs(sc.durationMs)
																											: "—"}
																									</span>
																									<span
																										className={`ci-num-r ${stTextCls}`}
																										style={{ width: "44px" }}
																									>
																										{sc.statusLabel}
																									</span>
																								</span>
																							</div>
																							{sc.nestedCalls.map((nc) => {
																								const nBase = `${nc.name}|${nc.status}|${nc.durationMs ?? ""}`;
																								const nOcc = (nestedSeen.get(nBase) ?? 0) + 1;
																								nestedSeen.set(nBase, nOcc);
																								const nDot = nc.degraded
																									? "var(--status-warning)"
																									: nc.status === "error" ||
																											nc.status === "failed"
																										? "var(--status-danger)"
																										: "var(--status-success)";
																								return (
																									<div
																										key={`${nBase}#${nOcc}`}
																										style={{
																											display: "flex",
																											alignItems: "center",
																											justifyContent: "space-between",
																											height: "24px",
																											paddingLeft: "16px",
																											fontSize: "13px",
																										}}
																									>
																										<span
																											style={{
																												display: "inline-flex",
																												alignItems: "center",
																												gap: "8px",
																											}}
																										>
																											<i
																												className="ci-dot5"
																												style={{ background: nDot }}
																											/>
																											<span className="ci-mono ci-secondary">
																												{nc.name}
																											</span>
																										</span>
																										<span
																											style={{
																												display: "inline-flex",
																												alignItems: "center",
																												gap: "16px",
																											}}
																										>
																											<span
																												className="ci-num-r ci-muted"
																												style={{ width: "60px" }}
																											>
																												{nc.durationMs != null
																													? fmtDurationMs(nc.durationMs)
																													: "—"}
																											</span>
																											<span
																												className={`ci-num-r ${nc.degraded ? "ci-warn" : "ci-secondary"}`}
																												style={{ width: "44px" }}
																											>
																												{nc.degraded
																													? "降级"
																													: nc.statusLabel}
																											</span>
																										</span>
																									</div>
																								);
																							})}
																						</div>
																					);
																				});
																			})()}
																		</div>
																	</div>
																)}
															</div>
														</div>
													</div>
												</div>
											</div>
											{!isLast && <div className="ci-div-x6" />}
										</div>
									);
								})}
								<ListFoldRow
									expanded={expandAllStepsList}
									totalCount={filteredSteps.length}
									onToggle={() =>
										setExpandedStepsScope((prev) => (prev === stepsFoldScope ? null : stepsFoldScope))
									}
								/>
							</div>
						</div>

						{/* wHm3h 本会话工具调用（7 列 + 204px 蓝色占比条 + 20 项默认折叠） */}
						<div className="ci-block-10 ci-sub-pt20">
							<div className="ci-sec-head">
								<span className="ci-sec-sub">本会话工具调用</span>
							</div>
							<div className="ci-table-scroll">
								<div className="ci-tool-table-inner">
									<div className="ci-th">
										<span style={{ width: "266px", flexShrink: 0 }}>工具</span>
										<span className="ci-num-r" style={{ width: "72px", flexShrink: 0 }}>
											次数
										</span>
										<span className="ci-num-r" style={{ width: "162px", flexShrink: 0 }}>
											总耗时
										</span>
										<span className="ci-num-r" style={{ width: "112px", flexShrink: 0 }}>
											结果体积
										</span>
										<span className="ci-num-r" style={{ width: "84px", flexShrink: 0 }}>
											失败
										</span>
										<span className="ci-num-r" style={{ width: "84px", flexShrink: 0 }}>
											降级
										</span>
										<span className="ci-num-r" style={{ width: "84px", flexShrink: 0 }}>
											截断
										</span>
									</div>
									<div className="ci-div-full" />
									{detail.tools.length === 0 ? (
										<div className="ci-muted" style={{ padding: "12px 0" }}>
											本会话暂无工具调用
										</div>
									) : (
										<>
											{visibleSessionTools.map((t) => {
												const fillPct = Math.max(4, Math.min(100, (t.calls / maxSessionToolCalls) * 100));
												return (
													<div
														key={t.name}
														className="ci-num"
														style={{ display: "flex", alignItems: "center", height: "34px" }}
													>
														<span
															style={{
																width: "266px",
																display: "flex",
																flexDirection: "column",
																gap: "3px",
																flexShrink: 0,
															}}
														>
															<span className="ci-mono ci-primary">{t.name}</span>
															<span className="ci-tool-trk-204">
																<i style={{ width: `${fillPct.toFixed(1)}%` }} />
															</span>
														</span>
														<span
															className="ci-num-r ci-primary"
															style={{ width: "72px", flexShrink: 0 }}
														>
															×{t.calls}
														</span>
														<span
															className="ci-num-r ci-secondary"
															style={{ width: "162px", flexShrink: 0 }}
														>
															{fmtDurationMs(t.totalMs)}
														</span>
														<span
															className="ci-num-r ci-secondary"
															style={{ width: "112px", flexShrink: 0 }}
														>
															{fmtBytes(t.resultBytes)}
														</span>
														<span
															className={`ci-num-r ${t.failures > 0 ? "ci-danger" : "ci-muted"}`}
															style={{ width: "84px", flexShrink: 0 }}
														>
															{t.failures || "—"}
														</span>
														<span
															className={`ci-num-r ${t.degraded > 0 ? "ci-warn" : "ci-muted"}`}
															style={{ width: "84px", flexShrink: 0 }}
														>
															{t.degraded || "—"}
														</span>
														<span
															className={`ci-num-r ${t.truncated > 0 ? "ci-warn" : "ci-muted"}`}
															style={{ width: "84px", flexShrink: 0 }}
														>
															{t.truncated || "—"}
														</span>
													</div>
												);
											})}
											<ListFoldRow
												expanded={expandAllSessionToolsList}
												totalCount={detail.tools.length}
												onToggle={() =>
													setExpandedSessionToolsScope((prev) => (prev === enterKey ? null : enterKey))
												}
											/>
											<div
												className="ci-num"
												style={{ display: "flex", alignItems: "center", height: "34px" }}
											>
												<span
													className="ci-primary"
													style={{ width: "266px", fontWeight: 500, flexShrink: 0 }}
												>
													共计 · {detail.tools.length} 类工具
												</span>
												<span
													className="ci-num-r ci-primary"
													style={{ width: "72px", fontWeight: 500, flexShrink: 0 }}
												>
													×{toolTotals.calls}
												</span>
												<span
													className="ci-num-r ci-primary"
													style={{ width: "162px", fontWeight: 500, flexShrink: 0 }}
												>
													{fmtDurationMs(toolTotals.totalMs)}
												</span>
												<span className="ci-num-r ci-secondary" style={{ width: "112px", flexShrink: 0 }}>
													{fmtBytes(toolTotals.resultBytes)}
												</span>
												<span
													className={`ci-num-r ${toolTotals.failures > 0 ? "ci-danger" : "ci-muted"}`}
													style={{ width: "84px", fontWeight: 500, flexShrink: 0 }}
												>
													{toolTotals.failures || "—"}
												</span>
												<span
													className={`ci-num-r ${toolTotals.degraded > 0 ? "ci-warn" : "ci-muted"}`}
													style={{ width: "84px", fontWeight: 500, flexShrink: 0 }}
												>
													{toolTotals.degraded || "—"}
												</span>
												<span
													className={`ci-num-r ${toolTotals.truncated > 0 ? "ci-warn" : "ci-muted"}`}
													style={{ width: "84px", fontWeight: 500, flexShrink: 0 }}
												>
													{toolTotals.truncated || "—"}
												</span>
											</div>
										</>
									)}
								</div>
							</div>
						</div>
					</section>
				</>
			)}
		</div>
	);
}
