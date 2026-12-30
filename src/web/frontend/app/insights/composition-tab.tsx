import { useMemo, useState } from "react";
import type { ContextInsightsOverview } from "../data/insights-api";
import { fmtBytes, fmtDurationMs, fmtRelativeTime, fmtTimeSegmentLabel, fmtTokens } from "./format";
import { DEFAULT_LIST_FOLD_LIMIT, ListFoldRow, staggerBandStyle, useGapBridgeLink } from "./shared";

const TOKEN_CAT_COLOR: Record<string, string> = {
	tool_definitions: "var(--insight-cat-tool-def)",
	tool_results: "var(--insight-cat-tool-result)",
	tool_calls: "var(--insight-cat-tool-call)",
	system: "var(--insight-cat-sys)",
	skills: "var(--insight-cat-skill)",
	messages: "var(--insight-cat-dialog)",
	thinking: "var(--insight-cat-thinking)",
	inject_and_summary: "var(--insight-cat-summary)",
};

const TIME_SEG_COLOR: Record<string, string> = {
	wait: "var(--insight-time-wait)",
	think: "var(--insight-time-think)",
	reply: "var(--insight-time-reply)",
	args: "var(--insight-time-args)",
	exec: "var(--insight-time-exec)",
	other: "var(--insight-time-other)",
};

interface CompositionTabProps {
	data: ContextInsightsOverview;
	enterKey?: string;
}

export function CompositionTab({ data, enterKey = "init" }: CompositionTabProps) {
	const tokLink = useGapBridgeLink();
	const timeLink = useGapBridgeLink();
	const [expandAllToolsList, setExpandAllToolsList] = useState(false);
	const [expandAllNestedList, setExpandAllNestedList] = useState(false);
	const [expandAllRunbooksList, setExpandAllRunbooksList] = useState(false);
	const [expandAllSkillsList, setExpandAllSkillsList] = useState(false);

	const visibleTokRows = data.tokenComposition.filter((c) => c.tokens > 0);
	const visibleTimeRows = data.timeBreakdown.segments.filter((s) => s.durationMs > 0);
	const tokenTotal = visibleTokRows.reduce((s, c) => s + c.tokens, 0);
	const maxToolCalls = useMemo(() => Math.max(1, ...data.tools.map((t) => t.calls)), [data.tools]);

	const toolTotals = data.tools.reduce(
		(acc, t) => ({
			calls: acc.calls + t.calls,
			totalMs: acc.totalMs + t.totalMs,
			resultBytes: acc.resultBytes + t.resultBytes,
			failures: acc.failures + t.failures,
			degraded: acc.degraded + t.degraded,
			truncated: acc.truncated + t.truncated,
		}),
		{ calls: 0, totalMs: 0, resultBytes: 0, failures: 0, degraded: 0, truncated: 0 },
	);
	const skillTotalLoads = data.skills.reduce((s, k) => s + k.loads, 0);

	const visibleTools = expandAllToolsList ? data.tools : data.tools.slice(0, DEFAULT_LIST_FOLD_LIMIT);
	const visibleNested = expandAllNestedList ? data.nestedCalls : data.nestedCalls.slice(0, DEFAULT_LIST_FOLD_LIMIT);
	const visibleRunbooks = expandAllRunbooksList ? data.runbooks : data.runbooks.slice(0, DEFAULT_LIST_FOLD_LIMIT);
	const visibleSkills = expandAllSkillsList ? data.skills : data.skills.slice(0, DEFAULT_LIST_FOLD_LIMIT);

	return (
		<div className="ci-tab-panel" data-page="composition" data-testid="insights-composition-tab">
			{/* nfk91 Token 构成与耗时分布双列（0 值默认隐藏 + 8px 分段条 + 48ms 桥接联动） */}
			<section key={`${enterKey}-c0`} className="ci-dual-36 ci-enter-band" style={staggerBandStyle(0)}>
				<div
					className="ci-block-12 ci-link-box"
					data-hot={tokLink.hotId ?? undefined}
					onPointerLeave={tokLink.clearNow}
				>
					<div className="ci-sec-head" style={{ height: "28px" }}>
						<span className="ci-sec-title">Token 构成</span>
					</div>
					<div className="ci-seg-strip ci-seg-8">
						{visibleTokRows.length > 0 ? (
							visibleTokRows.map((c) => (
								<span
									key={c.key}
									data-link={c.key}
									data-hot={tokLink.hotId === c.key ? "true" : undefined}
									title={`${c.label} · ${fmtTokens(c.tokens)}`}
									style={{
										flex: c.tokens,
										background: TOKEN_CAT_COLOR[c.key] ?? "var(--insight-bar-2)",
									}}
									onPointerEnter={() => tokLink.enter(c.key)}
									onPointerLeave={tokLink.leaveItem}
								/>
							))
						) : (
							<span style={{ flex: 1, background: "var(--bg-surface)" }} />
						)}
					</div>
					<div>
						{visibleTokRows.length === 0 ? (
							<div className="ci-muted" style={{ padding: "6px 0" }}>
								暂无 Token 构成数据
							</div>
						) : (
							<>
								{visibleTokRows.map((c) => (
									<div
										key={c.key}
										className="ci-kv-24"
										data-link={c.key}
										data-hot={tokLink.hotId === c.key ? "true" : undefined}
										onPointerEnter={() => tokLink.enter(c.key)}
										onPointerLeave={tokLink.leaveItem}
									>
										<span className="ci-kv-l8">
											<i
												className="ci-dot6 ci-leg-dot"
												style={{ background: TOKEN_CAT_COLOR[c.key] ?? "var(--insight-bar-2)" }}
											/>
											<span>{c.label}</span>
										</span>
										<span className="ci-kv-r12">
											<span className="ci-primary" style={{ width: "60px", textAlign: "right" }}>
												{fmtTokens(c.tokens)}
											</span>
											<span className="ci-muted" style={{ width: "56px", textAlign: "right" }}>
												{c.share.toFixed(1)}%
											</span>
										</span>
									</div>
								))}
								<div className="ci-kv-24">
									<span className="ci-primary" style={{ fontWeight: 500 }}>
										共计
									</span>
									<span className="ci-kv-r12">
										<span
											className="ci-primary"
											style={{ width: "60px", textAlign: "right", fontWeight: 500 }}
										>
											{fmtTokens(tokenTotal)}
										</span>
										<span className="ci-muted" style={{ width: "56px", textAlign: "right" }}>
											100.0%
										</span>
									</span>
								</div>
							</>
						)}
					</div>
				</div>

				<div
					className="ci-block-12 ci-link-box"
					data-hot={timeLink.hotId ?? undefined}
					onPointerLeave={timeLink.clearNow}
				>
					<div className="ci-sec-head ci-sec-head-end" style={{ height: "28px" }}>
						<span className="ci-sec-title">耗时分布</span>
						{data.timeBreakdown.avgOutputTokPerSec != null && (
							<span className="ci-muted ci-num">
								平均输出 {data.timeBreakdown.avgOutputTokPerSec.toFixed(0)} tok/s
							</span>
						)}
					</div>
					<div className="ci-seg-strip ci-seg-8">
						{visibleTimeRows.length > 0 ? (
							visibleTimeRows.map((s) => (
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
					<div>
						{visibleTimeRows.length === 0 ? (
							<div className="ci-muted" style={{ padding: "6px 0" }}>
								暂无耗时数据
							</div>
						) : (
							<>
								{visibleTimeRows.map((s) => (
									<div
										key={s.key}
										className="ci-kv-24"
										data-link={s.key}
										data-hot={timeLink.hotId === s.key ? "true" : undefined}
										onPointerEnter={() => timeLink.enter(s.key)}
										onPointerLeave={timeLink.leaveItem}
									>
										<span className="ci-kv-l8">
											<i
												className="ci-dot6 ci-leg-dot"
												style={{ background: TIME_SEG_COLOR[s.key] ?? "var(--insight-time-other)" }}
											/>
											<span>{fmtTimeSegmentLabel(s.key, s.label)}</span>
										</span>
										<span className="ci-kv-r12">
											<span className="ci-muted" style={{ width: "58px", textAlign: "right" }}>
												{s.count && s.count > 0 ? `${s.count} 次` : "—"}
											</span>
											<span className="ci-primary" style={{ width: "68px", textAlign: "right" }}>
												{fmtDurationMs(s.durationMs)}
											</span>
											<span className="ci-muted" style={{ width: "56px", textAlign: "right" }}>
												{s.share.toFixed(1)}%
											</span>
										</span>
									</div>
								))}
								<div className="ci-kv-24">
									<span className="ci-primary" style={{ fontWeight: 500 }}>
										共计
									</span>
									<span className="ci-kv-r12">
										<span className="ci-muted" style={{ width: "58px", textAlign: "right" }}>
											—
										</span>
										<span
											className="ci-primary"
											style={{ width: "68px", textAlign: "right", fontWeight: 500 }}
										>
											{fmtDurationMs(data.timeBreakdown.totalMs)}
										</span>
										<span className="ci-muted" style={{ width: "56px", textAlign: "right" }}>
											100.0%
										</span>
									</span>
								</div>
							</>
						)}
					</div>
				</div>
			</section>

			{/* yYTf7 工具调用与耗时（8 列扁平表 + 196px 蓝色占比条 + 20 项默认折叠） */}
			<section key={`${enterKey}-c1`} className="ci-block-10 ci-enter-band" style={staggerBandStyle(1)}>
				<div className="ci-sec-head">
					<span className="ci-sec-title">工具调用与耗时</span>
				</div>
				<div className="ci-table-scroll">
					<div className="ci-tool-table-inner">
						<div className="ci-th">
							<span style={{ width: "224px", flexShrink: 0 }}>工具</span>
							<span className="ci-num-r" style={{ width: "72px", flexShrink: 0 }}>
								次数
							</span>
							<span className="ci-num-r" style={{ width: "104px", flexShrink: 0 }}>
								总耗时
							</span>
							<span className="ci-num-r" style={{ width: "104px", flexShrink: 0 }}>
								结果体积
							</span>
							<span className="ci-num-r" style={{ width: "76px", flexShrink: 0 }}>
								失败
							</span>
							<span className="ci-num-r" style={{ width: "76px", flexShrink: 0 }}>
								降级
							</span>
							<span className="ci-num-r" style={{ width: "76px", flexShrink: 0 }}>
								截断
							</span>
							<span className="ci-num-r" style={{ width: "84px", flexShrink: 0 }}>
								最近使用
							</span>
						</div>
						<div className="ci-div-full" />
						{data.tools.length === 0 ? (
							<div className="ci-muted" style={{ padding: "16px 0" }}>
								暂无工具调用记录
							</div>
						) : (
							<>
								{visibleTools.map((tool) => {
									const fillPct = Math.max(4, Math.min(100, (tool.calls / maxToolCalls) * 100));
									return (
										<div
											key={tool.name}
											className="ci-num"
											style={{ display: "flex", alignItems: "center", height: "38px" }}
										>
											<span
												style={{
													width: "224px",
													display: "flex",
													flexDirection: "column",
													gap: "3px",
													flexShrink: 0,
												}}
											>
												<span className="ci-tool-name">{tool.name}</span>
												<span className="ci-tool-trk-196">
													<i style={{ width: `${fillPct.toFixed(1)}%` }} />
												</span>
											</span>
											<span className="ci-num-r ci-primary" style={{ width: "72px", flexShrink: 0 }}>
												×{tool.calls}
											</span>
											<span className="ci-num-r ci-secondary" style={{ width: "104px", flexShrink: 0 }}>
												{fmtDurationMs(tool.totalMs)}
											</span>
											<span className="ci-num-r ci-secondary" style={{ width: "104px", flexShrink: 0 }}>
												{fmtBytes(tool.resultBytes)}
											</span>
											<span
												className={`ci-num-r ${tool.failures > 0 ? "ci-danger" : "ci-muted"}`}
												style={{ width: "76px", flexShrink: 0 }}
											>
												{tool.failures || "—"}
											</span>
											<span
												className={`ci-num-r ${tool.degraded > 0 ? "ci-warn" : "ci-muted"}`}
												style={{ width: "76px", flexShrink: 0 }}
											>
												{tool.degraded || "—"}
											</span>
											<span
												className={`ci-num-r ${tool.truncated > 0 ? "ci-warn" : "ci-muted"}`}
												style={{ width: "76px", flexShrink: 0 }}
											>
												{tool.truncated || "—"}
											</span>
											<span className="ci-num-r ci-muted" style={{ width: "84px", flexShrink: 0 }}>
												{fmtRelativeTime(tool.lastUsedAt)}
											</span>
										</div>
									);
								})}
								<ListFoldRow
									expanded={expandAllToolsList}
									totalCount={data.tools.length}
									onToggle={() => setExpandAllToolsList((prev) => !prev)}
								/>
								<div
									style={{
										display: "flex",
										alignItems: "center",
										height: "38px",
										fontSize: "14px",
										fontVariantNumeric: "tabular-nums",
									}}
								>
									<span className="ci-primary" style={{ width: "224px", fontWeight: 500, flexShrink: 0 }}>
										共计 · {data.tools.length} 类工具
									</span>
									<span
										className="ci-num-r ci-primary"
										style={{ width: "72px", fontWeight: 500, flexShrink: 0 }}
									>
										×{toolTotals.calls}
									</span>
									<span
										className="ci-num-r ci-primary"
										style={{ width: "104px", fontWeight: 500, flexShrink: 0 }}
									>
										{fmtDurationMs(toolTotals.totalMs)}
									</span>
									<span className="ci-num-r ci-secondary" style={{ width: "104px", flexShrink: 0 }}>
										{fmtBytes(toolTotals.resultBytes)}
									</span>
									<span
										className={`ci-num-r ${toolTotals.failures > 0 ? "ci-danger" : "ci-muted"}`}
										style={{ width: "76px", fontWeight: 500, flexShrink: 0 }}
									>
										{toolTotals.failures || "—"}
									</span>
									<span
										className={`ci-num-r ${toolTotals.degraded > 0 ? "ci-warn" : "ci-muted"}`}
										style={{ width: "76px", fontWeight: 500, flexShrink: 0 }}
									>
										{toolTotals.degraded || "—"}
									</span>
									<span
										className={`ci-num-r ${toolTotals.truncated > 0 ? "ci-warn" : "ci-muted"}`}
										style={{ width: "76px", fontWeight: 500, flexShrink: 0 }}
									>
										{toolTotals.truncated || "—"}
									</span>
									<span className="ci-num-r ci-muted" style={{ width: "84px", flexShrink: 0 }}>
										—
									</span>
								</div>
							</>
						)}
					</div>
				</div>
			</section>

			{/* DBmzA codemode 嵌套子调用与 Runbook 执行双列（350px : 1fr，去表头与最近使用，首词分组） */}
			<section key={`${enterKey}-c2`} className="ci-dual-40 ci-enter-band" style={staggerBandStyle(2)}>
				<div className="ci-block-12">
					<div className="ci-sec-head">
						<span className="ci-sec-title">codemode 嵌套子调用</span>
					</div>
					{data.nestedCalls.length === 0 ? (
						<div className="ci-muted" style={{ padding: "8px 0" }}>
							暂无嵌套子调用记录
						</div>
					) : (
						<>
							{visibleNested.map((nc) => (
								<div
									key={nc.name}
									className="ci-num"
									style={{
										display: "flex",
										alignItems: "center",
										justifyContent: "space-between",
										height: "20px",
									}}
								>
									<span className="ci-mono ci-primary">{nc.name}</span>
									<span style={{ display: "inline-flex", alignItems: "baseline", gap: "10px" }}>
										<span className="ci-muted">{fmtDurationMs(nc.totalMs)}</span>
										<span className="ci-secondary" style={{ width: "44px", textAlign: "right" }}>
											×{nc.calls}
										</span>
									</span>
								</div>
							))}
							<ListFoldRow
								expanded={expandAllNestedList}
								totalCount={data.nestedCalls.length}
								onToggle={() => setExpandAllNestedList((prev) => !prev)}
							/>
						</>
					)}
				</div>

				<div className="ci-block-12">
					<div className="ci-sec-head">
						<span className="ci-sec-title">Runbook 执行</span>
					</div>
					{data.runbooks.length === 0 ? (
						<div className="ci-muted" style={{ padding: "8px 0" }}>
							暂无 Runbook 执行记录
						</div>
					) : (
						<>
							{visibleRunbooks.map((rb) => (
								<div
									key={rb.command}
									className="ci-num"
									style={{ display: "flex", alignItems: "center", height: "20px", gap: "12px" }}
								>
									<span
										className="ci-mono ci-primary"
										style={{
											flex: 1,
											minWidth: 0,
											overflow: "hidden",
											textOverflow: "ellipsis",
											whiteSpace: "nowrap",
										}}
										title={rb.command}
									>
										{rb.command}
									</span>
									<span className="ci-num-r ci-secondary" style={{ width: "52px", flexShrink: 0 }}>
										×{rb.calls}
									</span>
									<span className="ci-num-r ci-muted" style={{ width: "68px", flexShrink: 0 }}>
										{fmtDurationMs(rb.totalMs)}
									</span>
								</div>
							))}
							<ListFoldRow
								expanded={expandAllRunbooksList}
								totalCount={data.runbooks.length}
								onToggle={() => setExpandAllRunbooksList((prev) => !prev)}
							/>
						</>
					)}
				</div>
			</section>

			{/* Ykrsk 技能加载 */}
			<section key={`${enterKey}-c3`} className="ci-block-10 ci-enter-band" style={staggerBandStyle(3)}>
				<div className="ci-sec-head ci-sec-head-end">
					<span className="ci-sec-title">技能加载</span>
				</div>
				<div>
					<div className="ci-th">
						<span style={{ flex: 1 }}>技能</span>
						<span className="ci-num-r" style={{ width: "140px", flexShrink: 0 }}>
							加载次数
						</span>
						<span className="ci-num-r" style={{ width: "144px", flexShrink: 0 }}>
							最近加载
						</span>
					</div>
					<div className="ci-div-full" />
					{data.skills.length === 0 ? (
						<div className="ci-muted" style={{ padding: "12px 0" }}>
							暂无技能加载记录
						</div>
					) : (
						<>
							{visibleSkills.map((sk) => (
								<div
									key={sk.name}
									className="ci-num"
									style={{ display: "flex", alignItems: "center", height: "34px" }}
								>
									<span className="ci-mono ci-primary" style={{ flex: 1 }}>
										{sk.name}
									</span>
									<span className="ci-num-r ci-primary" style={{ width: "140px", flexShrink: 0 }}>
										×{sk.loads}
									</span>
									<span className="ci-num-r ci-muted" style={{ width: "144px", flexShrink: 0 }}>
										{fmtRelativeTime(sk.lastLoadedAt)}
									</span>
								</div>
							))}
							<ListFoldRow
								expanded={expandAllSkillsList}
								totalCount={data.skills.length}
								onToggle={() => setExpandAllSkillsList((prev) => !prev)}
							/>
							<div className="ci-num" style={{ display: "flex", alignItems: "center", height: "34px" }}>
								<span className="ci-primary" style={{ flex: 1, fontWeight: 500 }}>
									共计 · {data.skills.length} 个技能
								</span>
								<span
									className="ci-num-r ci-primary"
									style={{ width: "140px", flexShrink: 0, fontWeight: 500 }}
								>
									×{skillTotalLoads}
								</span>
								<span className="ci-num-r ci-muted" style={{ width: "144px", flexShrink: 0 }}>
									—
								</span>
							</div>
						</>
					)}
				</div>
			</section>

			{/* CWIMF 上下文压缩与分支 */}
			<section key={`${enterKey}-c4`} className="ci-block-14 ci-enter-band" style={staggerBandStyle(4)}>
				<div className="ci-sec-head">
					<span className="ci-sec-title">上下文压缩与分支</span>
				</div>
				<div className="ci-kpi-3">
					<div className="ci-kpi-c">
						<span className="ci-kpi-lbl">自动压缩</span>
						<span className={`ci-kpi-val-20 ${data.compactionStats.autoCompactions > 0 ? "ci-accent" : ""}`}>
							{data.compactionStats.autoCompactions} 次
						</span>
					</div>
					<div className="ci-kpi-vdiv-44" />
					<div className="ci-kpi-c">
						<span className="ci-kpi-lbl">上下文编辑</span>
						<span className="ci-kpi-val-20">{data.compactionStats.contextEdits} 次</span>
					</div>
					<div className="ci-kpi-vdiv-44" />
					<div className="ci-kpi-c">
						<span className="ci-kpi-lbl">分支摘要</span>
						<span className="ci-kpi-val-20">{data.compactionStats.branchSummaries} 次</span>
					</div>
				</div>
			</section>
		</div>
	);
}
