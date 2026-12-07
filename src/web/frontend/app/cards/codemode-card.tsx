import {
	ArrowLeft,
	ArrowRight,
	Check,
	ChevronDown,
	ChevronRight,
	CircleAlert,
	CircleCheck,
	CircleX,
	Clock3,
	CodeXml,
	Copy,
	LoaderCircle,
} from "lucide-react";
import { memo, type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { RunningCorner, RunningLight } from "../conversation/running-light";
import type { TranscriptFormat } from "../conversation/transcript-disclosure";
import type { Message } from "../data/web-state";
import { PreviewableImage } from "../images/image-preview";
import { IconSwap } from "../shell/icon-swap";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import { tokenizeJsLines } from "./codemode-highlight";
import {
	type CodemodeNestedCallView,
	mapSpecialTool,
	type SpecialStatus,
	type SpecialToolCall,
	type SpecialToolView,
} from "./special-tool-data";

export type CodemodeGroupEntry = {
	call: SpecialToolCall;
	result?: Message;
	live: boolean;
};

type CodemodeView = Extract<SpecialToolView, { kind: "codemode" }>;

function prefersReducedMotion(): boolean {
	return typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

function formatElapsed(ms: number | null): string {
	if (ms === null) return "";
	if (ms < 1000) return `${Math.round(ms)}ms`;
	return `${(ms / 1000).toFixed(1)}s`;
}

function CardStatusIcon({
	status,
	streaming = false,
	size = 12,
}: {
	status: SpecialStatus;
	streaming?: boolean;
	size?: number;
}) {
	if (status === "running" || (status === "pending" && streaming)) {
		return (
			<LoaderCircle
				size={size}
				className="special-tool-state special-tool-state--running cm-state-spin"
				aria-hidden="true"
			/>
		);
	}
	const Icon =
		status === "pending" || status === "cancelled" || status === "interrupted"
			? Clock3
			: status === "success"
				? CircleCheck
				: status === "error"
					? CircleX
					: CircleAlert;
	return <Icon size={size} className={`special-tool-state special-tool-state--${status}`} aria-hidden="true" />;
}

function NestedStatusIcon({ status }: { status: CodemodeNestedCallView["status"] }) {
	if (status === "running") {
		return (
			<LoaderCircle
				size={14}
				className="special-tool-state special-tool-state--running cm-state-spin"
				aria-hidden="true"
			/>
		);
	}
	if (status === "error") {
		return <CircleX size={14} className="special-tool-state special-tool-state--error" aria-hidden="true" />;
	}
	if (status === "cancelled") {
		return <Clock3 size={14} className="special-tool-state special-tool-state--interrupted" aria-hidden="true" />;
	}
	return <CircleCheck size={14} className="special-tool-state special-tool-state--success" aria-hidden="true" />;
}

function CompactCopyButton({ value, label }: { value: string; label: string }) {
	const { status, copy } = useCopyFeedback();
	return (
		<button
			type="button"
			className="btn-icon xs-24 special-tool-copy-btn"
			aria-label={status === "copied" ? "已复制" : label}
			title={status === "copied" ? "已复制" : label}
			data-copied={status === "copied" || undefined}
			onClick={() => void copy(value)}
		>
			<IconSwap
				active={status === "copied"}
				size={14}
				idle={<Copy size={14} aria-hidden="true" />}
				swapped={<Check size={14} aria-hidden="true" />}
			/>
		</button>
	);
}

function HighlightedJs({ code }: { code: string }) {
	const lines = tokenizeJsLines(code);
	return (
		<>
			{lines.map((line, idx) => (
				<span key={line.offset} className="cm-code-line">
					{line.tokens.map((tok) =>
						tok.kind === "plain" ? (
							<span key={tok.offset}>{tok.text}</span>
						) : (
							<span key={tok.offset} className={`cm-tok-${tok.kind}`}>
								{tok.text}
							</span>
						),
					)}
					{idx < lines.length - 1 ? "\n" : null}
				</span>
			))}
		</>
	);
}

/** 可中断、快关慢开的子调用折叠容器（对齐 storybook.html `toggleCollapse`：开 240ms / 关 150ms `--ease-out`）。 */
function CmCollapse({ open, children }: { open: boolean; children: ReactNode }) {
	const [rendered, setRendered] = useState(open);
	const boxRef = useRef<HTMLDivElement>(null);
	const initialOpenRef = useRef(open);

	if (open && !rendered) setRendered(true);

	useLayoutEffect(() => {
		const el = boxRef.current;
		if (!rendered || !el) return;

		if (initialOpenRef.current && open) {
			initialOpenRef.current = false;
			el.style.height = "auto";
			el.style.opacity = "1";
			return;
		}
		initialOpenRef.current = false;

		if (prefersReducedMotion()) {
			el.style.height = open ? "auto" : "0px";
			el.style.opacity = open ? "1" : "0";
			if (!open) setRendered(false);
			return;
		}

		const currentH = el.getBoundingClientRect().height;
		if (open) {
			const targetH = Math.ceil(el.scrollHeight);
			if (Math.abs(targetH - currentH) < 1) {
				el.style.height = "auto";
				el.style.opacity = "1";
				return;
			}
			el.style.height = `${currentH}px`;
			el.style.opacity = currentH > 0 ? getComputedStyle(el).opacity : "0";
			void el.offsetHeight;
			el.style.height = `${targetH}px`;
			el.style.opacity = "1";
			const onEnd = (event: TransitionEvent) => {
				if (event.target !== el || event.propertyName !== "height") return;
				el.style.height = "auto";
				el.removeEventListener("transitionend", onEnd);
			};
			el.addEventListener("transitionend", onEnd);
			return () => el.removeEventListener("transitionend", onEnd);
		}

		if (currentH < 1) {
			setRendered(false);
			return;
		}
		el.style.height = `${currentH}px`;
		el.style.opacity = getComputedStyle(el).opacity;
		void el.offsetHeight;
		el.style.height = "0px";
		el.style.opacity = "0";
		let done = false;
		const finish = () => {
			if (done) return;
			done = true;
			setRendered(false);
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
	}, [open, rendered]);

	if (!rendered) return null;

	return (
		<div
			ref={boxRef}
			className="cm-call-collapse"
			data-open={open ? "true" : "false"}
			inert={!open}
			style={initialOpenRef.current && open ? undefined : { height: "0px", opacity: 0 }}
		>
			{children}
		</div>
	);
}

function ExportCodemodeCard({ view, index, total }: { view: CodemodeView; index: number; total: number }) {
	const elapsed = formatElapsed(view.elapsedMs);
	const metaParts: string[] = [];
	if (total > 1) metaParts.push(`脚本 ${index + 1} / ${total}`);
	if (elapsed) metaParts.push(`已执行 ${elapsed}`);
	if (view.calls.length > 0) metaParts.push(`${view.calls.length} 次调用`);
	else if (view.lineCount > 0) metaParts.push(`${view.lineCount} 行`);
	return (
		<section className="special-tool special-tool--codemode" data-state={view.status}>
			<header className="special-tool-heading">
				<CodeXml size={18} aria-hidden="true" />
				<h3>{view.title}</h3>
				<output className="special-tool-status">
					<CardStatusIcon status={view.status} />
					<span>{view.summary}</span>
				</output>
			</header>
			{view.calls.length > 0 && (
				<ul className="cm-call-list" aria-label="脚本内部工具调用">
					{view.calls.map((item) => {
						const callImages = item.imageIndices
							.map((imgIdx) => ({ imgIdx, img: view.images[imgIdx] }))
							.filter((entry): entry is { imgIdx: number; img: { mimeType: string; data: string } } =>
								Boolean(entry.img),
							);
						return (
							<li className="cm-call-item" key={item.id}>
								<div className="cm-call-row cm-call-row--static">
									<span className="cm-call-left">
										<span className="cm-call-ico">
											<NestedStatusIcon status={item.status} />
										</span>
										<span className="cm-call-name">{item.name}</span>
										<span className="cm-call-args">{item.argsPreview}</span>
									</span>
									<span className="cm-call-right">
										<span>{item.durationMs !== null ? formatElapsed(item.durationMs) : "—"}</span>
									</span>
								</div>
								{(item.detail || callImages.length > 0) && (
									<div className="cm-call-detail-inner">
										<div className="cm-call-rail-col">
											<span className="cm-call-rail" />
										</div>
										<div className="cm-call-detail-stack">
											{callImages.length > 0 && (
												<div className="cm-img-row">
													{callImages.map(({ imgIdx, img }) => (
														<img
															key={`img-${imgIdx}`}
															className="cm-img-export"
															src={`data:${img.mimeType};base64,${img.data}`}
															alt={`脚本附图 ${imgIdx + 1}`}
														/>
													))}
												</div>
											)}
											{item.detail && (
												<div
													className={`cm-detail-box${item.status === "error" ? " cm-detail-box--error" : ""}`}
												>
													<pre className="cm-detail-text">{item.detail}</pre>
												</div>
											)}
										</div>
									</div>
								)}
							</li>
						);
					})}
				</ul>
			)}
			{view.calls.length === 0 && view.images.length > 0 && (
				<div className="cm-img-row">
					{view.images.map((img, imgIdx) => (
						<img
							key={`${img.mimeType}-${img.data.slice(0, 24)}-${imgIdx}`}
							className="cm-img-export"
							src={`data:${img.mimeType};base64,${img.data}`}
							alt={`脚本附图 ${imgIdx + 1}`}
						/>
					))}
				</div>
			)}
			{view.raw && (
				<div className={`cm-detail-box${view.status === "error" ? " cm-detail-box--error" : ""}`}>
					<pre className="cm-detail-text">{view.raw}</pre>
				</div>
			)}
			{metaParts.length > 0 && (
				<footer className="special-tool-footer cm-footer">
					<small className="cm-footer-meta">{metaParts.join(" · ")}</small>
				</footer>
			)}
		</section>
	);
}

export const CodemodeGroupCard = memo(function CodemodeGroupCard({
	items,
	format,
}: {
	items: CodemodeGroupEntry[];
	format?: TranscriptFormat;
}) {
	const total = items.length;
	const [selectedIdx, setSelectedIdx] = useState(Math.max(0, total - 1));
	const [pinnedByUser, setPinnedByUser] = useState(false);
	const prevTotalRef = useRef(total);
	const [expandedSources, setExpandedSources] = useState<Record<string, boolean>>({});
	const [expandedNested, setExpandedNested] = useState<Record<string, boolean>>({});
	const [slideState, setSlideState] = useState<{ dir: "next" | "prev"; nonce: number } | null>(null);
	const [measuredCodeH, setMeasuredCodeH] = useState<number | null>(null);
	const viewportRef = useRef<HTMLDivElement>(null);
	const preRef = useRef<HTMLPreElement>(null);
	const prevStreamingRef = useRef(false);
	const prevCallIdRef = useRef("");
	const [freshEnter, setFreshEnter] = useState(() => Boolean(items[0]?.live) && !format && !prefersReducedMotion());

	useEffect(() => {
		if (total > prevTotalRef.current && !pinnedByUser) {
			setSelectedIdx(total - 1);
			if (!prefersReducedMotion()) {
				setSlideState((prev) => ({ dir: "next", nonce: (prev?.nonce ?? 0) + 1 }));
			}
		} else if (selectedIdx >= total) {
			setSelectedIdx(Math.max(0, total - 1));
		}
		prevTotalRef.current = total;
	}, [total, pinnedByUser, selectedIdx]);

	const clampedIdx = total > 0 ? Math.min(selectedIdx, total - 1) : 0;
	const current = total > 0 ? items[clampedIdx] : undefined;
	const mapped = current && !format ? mapSpecialTool(current.call, current.result, current.live) : undefined;
	const view: CodemodeView | undefined = mapped && mapped.kind === "codemode" ? mapped : undefined;
	const callId = current?.call.id ?? "";
	const sourceExpanded = Boolean(callId && expandedSources[callId]);
	const displayCode = view ? view.code || (view.streamingCode ? "// 正在生成脚本…" : "") : "";
	const streamingCode = Boolean(view?.streamingCode);
	const collapsedHeight = view ? Math.min(168, Math.max(48, Math.max(1, view.lineCount) * 18 + 24)) : 48;

	// 实测代码区内容高度用于展开/收起精准过渡（避免 460px 盲区卡顿），并在流式生成期间自动贴底滚动露出最新代码行。
	useLayoutEffect(() => {
		if (!displayCode || !preRef.current) return;
		const contentH = Math.ceil(preRef.current.scrollHeight);
		const nextMeasured = Math.min(460, Math.max(collapsedHeight, contentH));
		setMeasuredCodeH((prev) => (prev === nextMeasured ? prev : nextMeasured));

		const vp = viewportRef.current;
		const callSwitched = prevCallIdRef.current !== callId;
		if (vp) {
			if (streamingCode && !sourceExpanded) {
				vp.scrollTop = vp.scrollHeight;
			} else if ((callSwitched || prevStreamingRef.current) && !streamingCode && !sourceExpanded) {
				vp.scrollTop = 0;
			}
		}
		prevStreamingRef.current = streamingCode;
		prevCallIdRef.current = callId;
	}, [callId, displayCode, streamingCode, sourceExpanded, collapsedHeight]);

	if (total === 0) return null;

	// 导出（HTML / PNG）静默化：依次展开全部脚本摘要、输出与内联图片，剥离翻页与折展交互。
	if (format) {
		return (
			<>
				{items.map((entry, idx) => {
					const exportView = mapSpecialTool(entry.call, entry.result, false);
					if (!exportView || exportView.kind !== "codemode") return null;
					return <ExportCodemodeCard key={entry.call.id} view={exportView} index={idx} total={total} />;
				})}
			</>
		);
	}

	if (!current || !view) return null;

	const isActive = view.status === "running" || view.status === "pending";
	const hasFeather =
		(measuredCodeH !== null ? measuredCodeH > collapsedHeight + 2 : view.lineCount > 8) || view.streamingCode;
	const hasReturnOutput = !isActive && view.status !== "error" && Boolean(view.raw.trim());
	const expandedTargetH = measuredCodeH ?? Math.min(460, Math.max(collapsedHeight, view.lineCount * 18 + 24));

	const elapsed = formatElapsed(view.elapsedMs);
	const metaParts: string[] = [];
	if (total > 1) metaParts.push(`脚本 ${clampedIdx + 1} / ${total}`);
	if (view.streamingCode) {
		metaParts.push("javascript");
		metaParts.push(`${view.lineCount} 行`);
	} else {
		if (elapsed) metaParts.push(`已执行 ${elapsed}`);
		else if (isActive) metaParts.push("执行中");
		if (view.calls.length > 0) metaParts.push(`${view.calls.length} 次调用`);
		else if (view.lineCount > 0) metaParts.push(`${view.lineCount} 行`);
	}

	const toggleSource = () => {
		setExpandedSources((prev) => ({ ...prev, [callId]: !prev[callId] }));
	};

	const toggleNested = (nestedId: string) => {
		const key = `${callId}:${nestedId}`;
		setExpandedNested((prev) => ({ ...prev, [key]: !prev[key] }));
	};

	const stepPage = (delta: number) => {
		const next = Math.max(0, Math.min(total - 1, clampedIdx + delta));
		if (next === clampedIdx) return;
		setSelectedIdx(next);
		setPinnedByUser(next !== total - 1);
		if (!prefersReducedMotion()) {
			setSlideState((prev) => ({ dir: next > clampedIdx ? "next" : "prev", nonce: (prev?.nonce ?? 0) + 1 }));
		}
	};

	// 若某张返回图片未被任何子调用的 imageIndices 认领，留在卡片末尾兜底展示，避免丢图。
	const claimedImages = new Set<number>();
	for (const c of view.calls) {
		for (const idx of c.imageIndices) claimedImages.add(idx);
	}
	const orphanImages = view.images.map((img, idx) => ({ idx, img })).filter(({ idx }) => !claimedImages.has(idx));

	return (
		<section
			className="special-tool special-tool--codemode"
			data-state={view.status}
			data-fresh={freshEnter || undefined}
			data-tool-call-id={callId}
			onAnimationEnd={(event) => {
				if (event.target === event.currentTarget) setFreshEnter(false);
			}}
		>
			<RunningCorner active={isActive} />
			<div
				className="cm-page-body"
				key={slideState ? `${callId}-${slideState.nonce}` : callId}
				data-slide={slideState?.dir}
				onAnimationEnd={(event) => {
					if (event.target === event.currentTarget) setSlideState(null);
				}}
			>
				<header className="special-tool-heading">
					<CodeXml size={18} aria-hidden="true" />
					<h3>{view.title}</h3>
					<output
						className="special-tool-status"
						data-active={isActive || undefined}
						key={`${callId}-${view.status}`}
					>
						<CardStatusIcon status={view.status} streaming={view.streamingCode} />
						<RunningLight active={isActive}>{view.summary}</RunningLight>
					</output>
				</header>

				{displayCode && (
					<div
						ref={viewportRef}
						className="cm-code-viewport"
						data-expanded={sourceExpanded || undefined}
						data-streaming={view.streamingCode || undefined}
						style={{ maxHeight: `${sourceExpanded ? expandedTargetH : collapsedHeight}px` }}
					>
						{sourceExpanded && view.code && (
							<div className="cm-code-copy">
								<CompactCopyButton value={view.code} label="复制脚本源码" />
							</div>
						)}
						<pre ref={preRef} className="cm-code-pre" data-streaming={view.streamingCode || undefined}>
							<code>
								<HighlightedJs code={displayCode} />
							</code>
						</pre>
						{hasFeather && (
							<>
								<div className="cm-feather-top" aria-hidden="true" />
								<div className="cm-feather-bottom" aria-hidden="true" />
							</>
						)}
					</div>
				)}

				{view.calls.length > 0 && (
					<ul className="cm-call-list" data-live={isActive || undefined} aria-label="脚本内部工具调用">
						{view.calls.map((item) => {
							const nestedKey = `${callId}:${item.id}`;
							const canExpand = item.status !== "running";
							const isOpen = canExpand && Boolean(expandedNested[nestedKey]);
							const callImages = item.imageIndices
								.map((imgIdx) => ({ imgIdx, img: view.images[imgIdx] }))
								.filter((entry): entry is { imgIdx: number; img: { mimeType: string; data: string } } =>
									Boolean(entry.img),
								);
							return (
								<li className="cm-call-item" key={item.id}>
									<button
										type="button"
										className="cm-call-row"
										data-open={isOpen || undefined}
										disabled={!canExpand}
										aria-expanded={canExpand ? isOpen : undefined}
										onClick={() => canExpand && toggleNested(item.id)}
									>
										<span className="cm-call-left">
											<span className="cm-call-ico">
												<NestedStatusIcon status={item.status} />
											</span>
											<span className="cm-call-name">{item.name}</span>
											<span className="cm-call-args">{item.argsPreview}</span>
										</span>
										<span className="cm-call-right">
											{item.status === "running" ? (
												<RunningLight active={current.live}>执行中</RunningLight>
											) : (
												<span>{item.durationMs !== null ? formatElapsed(item.durationMs) : "—"}</span>
											)}
											{canExpand && (
												<span className="cm-call-chev" aria-hidden="true">
													<ChevronRight size={12} />
												</span>
											)}
										</span>
									</button>
									{canExpand && (
										<CmCollapse open={isOpen}>
											<div className="cm-call-detail-inner">
												<div className="cm-call-rail-col" aria-hidden="true">
													<span className="cm-call-rail" />
												</div>
												<div className="cm-call-detail-stack">
													{callImages.length > 0 && (
														<div className="cm-img-row">
															{callImages.map(({ imgIdx, img }) => (
																<PreviewableImage
																	key={`thumb-${imgIdx}`}
																	src={`data:${img.mimeType};base64,${img.data}`}
																	alt={`脚本附图 ${imgIdx + 1}`}
																	className="cm-img-thumb-pic"
																	buttonClassName="cm-img-thumb"
																	label={`预览脚本附图 ${imgIdx + 1}`}
																/>
															))}
														</div>
													)}
													{(item.detail || callImages.length === 0) && (
														<div
															className={`cm-detail-box${item.status === "error" ? " cm-detail-box--error" : ""}`}
														>
															<pre className="cm-detail-text">{item.detail || "已返回空结果"}</pre>
															{item.detail && (
																<CompactCopyButton
																	value={item.detail}
																	label={`复制 ${item.name} 返回详情`}
																/>
															)}
														</div>
													)}
												</div>
											</div>
										</CmCollapse>
									)}
								</li>
							);
						})}
					</ul>
				)}

				{orphanImages.length > 0 && (
					<div className="cm-img-row">
						{orphanImages.map(({ idx, img }) => (
							<PreviewableImage
								key={idx}
								src={`data:${img.mimeType};base64,${img.data}`}
								alt={`脚本附图 ${idx + 1}`}
								className="cm-img-thumb-pic"
								buttonClassName="cm-img-thumb"
								label={`预览脚本附图 ${idx + 1}`}
							/>
						))}
					</div>
				)}

				{hasReturnOutput && (
					<CmCollapse open={sourceExpanded}>
						<div className="cm-return-wrap">
							<span className="cm-return-label">返回内容</span>
							<div className="cm-detail-box cm-detail-box--output">
								<pre className="cm-detail-text">{view.raw}</pre>
								<CompactCopyButton value={view.raw} label="复制返回内容" />
							</div>
						</div>
					</CmCollapse>
				)}

				{view.status === "error" && view.errors.length > 0 && (
					<p className="special-tool-result-error">
						<CircleAlert size={14} aria-hidden="true" />
						<span>{view.errors[0]}</span>
					</p>
				)}
			</div>

			<footer className="special-tool-footer cm-footer">
				<small className="cm-footer-meta">{metaParts.join(" · ")}</small>
				<div className="cm-footer-actions">
					{(view.code || hasReturnOutput) && (
						<button
							type="button"
							className="special-tool-detail-trigger cm-source-toggle"
							aria-expanded={sourceExpanded}
							aria-label={sourceExpanded ? "收起源码与返回内容" : "展开源码与返回内容"}
							onClick={toggleSource}
						>
							<span>{sourceExpanded ? "收起" : "展开"}</span>
							<ChevronDown
								size={12}
								className={`cm-source-chev${sourceExpanded ? " cm-source-chev--open" : ""}`}
								aria-hidden="true"
							/>
						</button>
					)}
					{total > 1 && (
						<>
							<span className="cm-footer-sep" aria-hidden="true" />
							<div className="cm-pager">
								<button
									type="button"
									className="btn-icon xs-24 cm-pager-btn"
									aria-label="上一条脚本"
									title="上一条脚本"
									disabled={clampedIdx <= 0}
									onClick={() => stepPage(-1)}
								>
									<ArrowLeft size={14} aria-hidden="true" />
								</button>
								<button
									type="button"
									className="btn-icon xs-24 cm-pager-btn"
									aria-label="下一条脚本"
									title="下一条脚本"
									disabled={clampedIdx >= total - 1}
									onClick={() => stepPage(1)}
								>
									<ArrowRight size={14} aria-hidden="true" />
								</button>
							</div>
						</>
					)}
				</div>
			</footer>
		</section>
	);
});
