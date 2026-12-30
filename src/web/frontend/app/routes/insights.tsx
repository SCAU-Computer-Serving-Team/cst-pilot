import { type CSSProperties, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "react-router";
import {
	type ContextInsightsOverview,
	type ContextInsightsSessionDetail,
	fetchInsightsOverview,
	fetchInsightsSession,
} from "../data/insights-api";
import { CompositionTab } from "../insights/composition-tab";
import { DateRangePicker, type DateRangeSelection } from "../insights/date-range-picker";
import { normalizeYmd } from "../insights/format";
import "../insights/insights.css";
import { OverviewTab } from "../insights/overview-tab";
import { SessionTab } from "../insights/session-tab";
import { InsightsSkeleton } from "../insights/shared";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { SidebarHeaderToggle } from "../shell/workspace-shell-context";

type TopicTab = "overview" | "composition" | "session";

const TABS: readonly { id: TopicTab; label: string }[] = [
	{ id: "overview", label: "概览" },
	{ id: "composition", label: "构成与工具" },
	{ id: "session", label: "会话明细" },
];

const PREVIEW_OVERVIEW: ContextInsightsOverview = {
	range: { from: null, to: null, sessionCount: 0, totalSessionCount: 0 },
	kpi: {
		totalTokens: 0,
		apiCost: { cny: 0, usd: 0, pricedModels: 0, totalModels: 0 },
		cacheHitRate: null,
		toolCalls: 0,
	},
	dailyTrend: [],
	cstoa: { usedInRange: false, balance: null, totalPoints: 0, models: [] },
	activityHeatmap: [],
	models: [],
	qualitySignals: {
		toolFailures: 0,
		outputTruncated: 0,
		modelErrors: 0,
		toolDegraded: 0,
		userAborted: 0,
		total: 0,
	},
	sessions: [],
	tokenComposition: [],
	timeBreakdown: { totalMs: 0, avgOutputTokPerSec: null, segments: [] },
	tools: [],
	nestedCalls: [],
	runbooks: [],
	skills: [],
	compactionStats: { autoCompactions: 0, contextEdits: 0, branchSummaries: 0 },
};

function parseTab(raw: string | null): TopicTab {
	if (raw === "composition" || raw === "session") return raw;
	return "overview";
}

export default function InsightsRoute() {
	const [searchParams, setSearchParams] = useSearchParams();
	const preview = searchParams.get("preview") === "1";
	const activeTab = parseTab(searchParams.get("tab"));
	const urlSessionId = searchParams.get("sessionId")?.trim() || null;
	const urlLeafId = searchParams.get("leafId")?.trim() || null;

	const dateRange: DateRangeSelection = useMemo(() => {
		const date = normalizeYmd(searchParams.get("date"));
		if (date) return { from: null, to: null, date };
		let from = normalizeYmd(searchParams.get("from"));
		let to = normalizeYmd(searchParams.get("to"));
		if (from && to && from > to) [from, to] = [to, from];
		return { from, to, date: null };
	}, [searchParams]);

	const rangeFrom = dateRange.from;
	const rangeTo = dateRange.to;
	const rangeDate = dateRange.date;
	const rangeKey = `${rangeFrom ?? ""}|${rangeTo ?? ""}|${rangeDate ?? ""}`;

	// 进入单日筛选前记住基础日期区间，再次点选取消单日时恢复原范围；显式改区间或重置时覆盖基础范围（M4-P1-08）。
	const baseDateRangeRef = useRef<{ from: string | null; to: string | null }>({
		from: rangeDate ? null : rangeFrom,
		to: rangeDate ? null : rangeTo,
	});
	useEffect(() => {
		if (!rangeDate) {
			baseDateRangeRef.current = { from: rangeFrom, to: rangeTo };
		}
	}, [rangeDate, rangeFrom, rangeTo]);

	const [overviewState, setOverviewState] = useState<{
		key: string;
		data: ContextInsightsOverview;
	} | null>(null);
	const [overviewLoading, setOverviewLoading] = useState(!preview);
	const [overviewErrorState, setOverviewErrorState] = useState<{
		key: string;
		message: string;
	} | null>(null);

	const [sessionLoading, setSessionLoading] = useState(false);

	const [enterShift, setEnterShift] = useState<number>(0);
	const prevTabRef = useRef<TopicTab>(activeTab);
	const bodyScrollRef = useRef<HTMLDivElement>(null);
	useSmoothWheel(bodyScrollRef);
	const tabRefs = useRef<Record<TopicTab, HTMLButtonElement | null>>({
		overview: null,
		composition: null,
		session: null,
	});
	const [indicator, setIndicator] = useState<{ x: number; w: number; instant: boolean }>({
		x: 0,
		w: 0,
		instant: true,
	});

	const updateParams = useCallback(
		(mutator: (next: URLSearchParams) => void) => {
			setSearchParams(
				(prev) => {
					const next = new URLSearchParams(prev);
					mutator(next);
					return next;
				},
				{ replace: true },
			);
		},
		[setSearchParams],
	);

	const handleSwitchTab = useCallback(
		(nextTab: TopicTab) => {
			if (nextTab === activeTab) return;
			const order: TopicTab[] = ["overview", "composition", "session"];
			const prevIdx = order.indexOf(activeTab);
			const nextIdx = order.indexOf(nextTab);
			setEnterShift(nextIdx > prevIdx ? 8 : -8);
			prevTabRef.current = nextTab;
			updateParams((p) => {
				if (nextTab === "overview") p.delete("tab");
				else p.set("tab", nextTab);
			});
		},
		[activeTab, updateParams],
	);

	useLayoutEffect(() => {
		const el = tabRefs.current[activeTab];
		if (!el) return;
		setIndicator((prev) => ({
			x: el.offsetLeft,
			w: el.offsetWidth,
			instant: prev.w === 0,
		}));
		if (bodyScrollRef.current) {
			bodyScrollRef.current.scrollTop = 0;
		}
	}, [activeTab]);

	useEffect(() => {
		if (preview) {
			setOverviewState({ key: rangeKey, data: PREVIEW_OVERVIEW });
			setOverviewErrorState(null);
			setOverviewLoading(false);
			return;
		}
		const controller = new AbortController();
		setOverviewLoading(true);
		setOverviewErrorState(null);
		void fetchInsightsOverview({ from: rangeFrom, to: rangeTo, date: rangeDate }, controller.signal)
			.then((data) => {
				if (!controller.signal.aborted) {
					setOverviewState({ key: rangeKey, data });
					setOverviewLoading(false);
				}
			})
			.catch((err: unknown) => {
				if (controller.signal.aborted) return;
				setOverviewErrorState({
					key: rangeKey,
					message: err instanceof Error ? err.message : "加载上下文洞察失败",
				});
				setOverviewLoading(false);
			});
		return () => controller.abort();
	}, [preview, rangeKey, rangeFrom, rangeTo, rangeDate]);

	const activeOverviewError = overviewErrorState?.key === rangeKey ? overviewErrorState.message : null;
	const isOverviewReady = !overviewLoading && !activeOverviewError && overviewState?.key === rangeKey;
	const activeOverview = isOverviewReady ? overviewState.data : null;
	const showOverviewSkeleton = !preview && !activeOverviewError && !activeOverview;

	// 区分外部 URL 直达会话与页面内普通选择：外部直达独立于日期区间，普通选择在主动改日期后清空并随新列表重选（R4-P1-01）。
	const pinnedDeepLinkRef = useRef<string | null>(urlSessionId);
	const sessionReqSeqRef = useRef(0);
	const [sessionSeqState, setSessionSeqState] = useState<{
		key: string;
		seq: number;
		data: ContextInsightsSessionDetail;
	} | null>(null);
	const [sessionSeqError, setSessionSeqError] = useState<{
		key: string;
		seq: number;
		message: string;
	} | null>(null);

	const effectiveSessionId = urlSessionId || activeOverview?.sessions[0]?.id || null;
	const sessionKey = `${effectiveSessionId ?? ""}|${urlLeafId ?? ""}`;

	useEffect(() => {
		if (preview || activeTab !== "session" || !effectiveSessionId) {
			setSessionLoading(false);
			if (!effectiveSessionId) {
				setSessionSeqError(null);
			}
			return;
		}
		const seq = ++sessionReqSeqRef.current;
		const controller = new AbortController();
		setSessionLoading(true);
		setSessionSeqError(null);
		setSessionSeqState((prev) => (prev && prev.key === sessionKey ? prev : null));
		void fetchInsightsSession(effectiveSessionId, urlLeafId, controller.signal)
			.then((detail) => {
				if (!controller.signal.aborted && sessionReqSeqRef.current === seq) {
					setSessionSeqState({ key: sessionKey, seq, data: detail });
					setSessionSeqError(null);
					setSessionLoading(false);
				}
			})
			.catch((err: unknown) => {
				if (controller.signal.aborted || sessionReqSeqRef.current !== seq) return;
				// 同键重试失败时清除旧明细，绝不同时展示过期分支与报错（R4-P1-01）。
				setSessionSeqState(null);
				setSessionSeqError({
					key: sessionKey,
					seq,
					message: err instanceof Error ? err.message : "加载会话明细失败",
				});
				setSessionLoading(false);
			});
		return () => controller.abort();
	}, [preview, activeTab, effectiveSessionId, urlLeafId, sessionKey]);

	const activeSessionError =
		sessionSeqError?.key === sessionKey && sessionSeqError.seq === sessionReqSeqRef.current
			? sessionSeqError.message
			: null;
	const activeSessionDetail =
		!sessionLoading &&
		!activeSessionError &&
		sessionSeqState?.key === sessionKey &&
		sessionSeqState.data.sessionId === effectiveSessionId
			? sessionSeqState.data
			: null;

	const handleDateRangeChange = (next: DateRangeSelection) => {
		const normDate = normalizeYmd(next.date);
		if (!normDate) {
			let f = normalizeYmd(next.from);
			let t = normalizeYmd(next.to);
			if (f && t && f > t) [f, t] = [t, f];
			baseDateRangeRef.current = { from: f, to: t };
		}
		updateParams((p) => {
			if (normDate) {
				p.set("date", normDate);
				p.delete("from");
				p.delete("to");
			} else {
				p.delete("date");
				let f = normalizeYmd(next.from);
				let t = normalizeYmd(next.to);
				if (f && t && f > t) [f, t] = [t, f];
				if (f) p.set("from", f);
				else p.delete("from");
				if (t) p.set("to", t);
				else p.delete("to");
			}
			// 仅普通页面内选择在切换日期时清空旧会话与分支，外部直达保留独立路径（R4-P1-01）。
			if (!pinnedDeepLinkRef.current) {
				p.delete("sessionId");
				p.delete("leafId");
			}
		});
	};

	const handleSelectHeatmapDate = (nextDate: string | null) => {
		if (nextDate) {
			if (!dateRange.date) {
				baseDateRangeRef.current = { from: dateRange.from, to: dateRange.to };
			}
			handleDateRangeChange({ from: null, to: null, date: nextDate });
		} else {
			handleDateRangeChange({
				from: baseDateRangeRef.current.from,
				to: baseDateRangeRef.current.to,
				date: null,
			});
		}
	};

	const handleOpenSessionDetail = (sessionId: string) => {
		pinnedDeepLinkRef.current = null;
		setEnterShift(8);
		updateParams((p) => {
			p.set("tab", "session");
			p.set("sessionId", sessionId);
			p.delete("leafId");
		});
	};

	return (
		<main className="ci-page" aria-label="上下文洞察">
			<header className="chat-header subpage-header">
				<div className="subpage-header-left">
					<SidebarHeaderToggle />
				</div>
				<div className="subpage-header-center">
					<div className="subpage-header-title">
						<h1 className="ci-title cjk">上下文洞察</h1>
						{activeOverview && (
							<span className="ci-head-stat">
								<span aria-hidden="true">·</span>
								<span>{activeOverview.range.sessionCount} 个会话</span>
							</span>
						)}
					</div>
				</div>
				<div className="subpage-header-right" aria-hidden="true" />
			</header>

			<div
				ref={bodyScrollRef}
				className="ci-body-band"
				data-page={activeTab}
				style={{ "--ci-enter-shift": `${enterShift}px` } as CSSProperties}
			>
				<div className="ci-spine">
					<div className="ci-body-nav-row">
						<div className="ci-tabs-bar" role="tablist" aria-label="上下文洞察专题">
							{TABS.map((t) => (
								<button
									key={t.id}
									ref={(el) => {
										tabRefs.current[t.id] = el;
									}}
									type="button"
									role="tab"
									aria-selected={activeTab === t.id}
									className="ci-topic-tab"
									data-active={activeTab === t.id ? "true" : "false"}
									onClick={() => handleSwitchTab(t.id)}
								>
									<span className="cjk">{t.label}</span>
								</button>
							))}
							<span
								className="ci-tab-indicator"
								data-instant={indicator.instant ? "true" : "false"}
								style={{
									transform: `translateX(${indicator.x}px) scaleX(${indicator.w})`,
								}}
							/>
						</div>
						<DateRangePicker value={dateRange} onChange={handleDateRangeChange} loading={showOverviewSkeleton} />
					</div>
					{activeOverviewError && activeTab !== "session" && (
						<div className="ci-danger" role="alert">
							{activeOverviewError}
						</div>
					)}
					{showOverviewSkeleton && activeTab !== "session" && <InsightsSkeleton topic={activeTab} />}

					{activeOverview && activeTab === "overview" && (
						<OverviewTab
							data={activeOverview}
							enterKey={rangeKey}
							selectedDate={dateRange.date}
							onSelectHeatmapDate={handleSelectHeatmapDate}
							onOpenSessionDetail={handleOpenSessionDetail}
						/>
					)}

					{activeOverview && activeTab === "composition" && (
						<CompositionTab data={activeOverview} enterKey={rangeKey} />
					)}

					{activeTab === "session" && (activeOverview || urlSessionId) && (
						<SessionTab
							sessions={activeOverview?.sessions ?? []}
							selectedSessionId={effectiveSessionId}
							enterKey={sessionKey}
							detail={activeSessionDetail}
							loading={sessionLoading}
							error={activeSessionError}
							onSelectSession={(sid) => {
								pinnedDeepLinkRef.current = null;
								updateParams((p) => {
									if (sid) p.set("sessionId", sid);
									else p.delete("sessionId");
									p.delete("leafId");
								});
							}}
							onSelectBranch={(lid) =>
								updateParams((p) => {
									if (effectiveSessionId) p.set("sessionId", effectiveSessionId);
									if (lid) p.set("leafId", lid);
									else p.delete("leafId");
								})
							}
						/>
					)}
					{activeTab === "session" &&
						!activeOverview &&
						!urlSessionId &&
						(activeOverviewError ? (
							<div className="ci-danger">{activeOverviewError}</div>
						) : (
							<InsightsSkeleton topic="session" />
						))}
				</div>
			</div>
		</main>
	);
}
