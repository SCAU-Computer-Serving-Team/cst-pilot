import { ChevronDown, ChevronUp } from "lucide-react";
import { type CSSProperties, Fragment, useCallback, useEffect, useRef, useState } from "react";

export const DEFAULT_LIST_FOLD_LIMIT = 20;

const STAGGER_DELAYS_MS = [0, 35, 65, 90, 115, 135] as const;

export function staggerBandStyle(index: number): CSSProperties {
	const delay = STAGGER_DELAYS_MS[Math.min(index, STAGGER_DELAYS_MS.length - 1)];
	return { "--ci-enter-delay": `${delay}ms` } as CSSProperties;
}

/**
 * 48ms 间隙桥接联动状态（对齐 design/storybook.html `wireLinkBox`）：
 * 指针从分段条移向图例行或跨过相邻缝隙时不断档闪回。
 */
export function useGapBridgeLink() {
	const [hotId, setHotId] = useState<string | null>(null);
	const timerRef = useRef<number | null>(null);

	const clearNow = useCallback(() => {
		if (timerRef.current != null) {
			window.clearTimeout(timerRef.current);
			timerRef.current = null;
		}
		setHotId(null);
	}, []);

	const enter = useCallback((id: string) => {
		if (timerRef.current != null) {
			window.clearTimeout(timerRef.current);
			timerRef.current = null;
		}
		setHotId(id);
	}, []);

	const leaveItem = useCallback(() => {
		if (timerRef.current != null) window.clearTimeout(timerRef.current);
		timerRef.current = window.setTimeout(() => {
			timerRef.current = null;
			setHotId(null);
		}, 48);
	}, []);

	useEffect(() => {
		return () => {
			if (timerRef.current != null) window.clearTimeout(timerRef.current);
		};
	}, []);

	return { hotId, enter, leaveItem, clearNow };
}

/**
 * 展开全部 / 收起全部双箭头弹性变形图标（对齐 design/storybook.html `ci-swap-ico`）。
 */
export function DualChevronIcon({ swapped }: { swapped: boolean }) {
	return (
		<span className="ci-swap-ico" data-swapped={swapped ? "true" : "false"} aria-hidden="true">
			<svg
				width="12"
				height="12"
				viewBox="0 0 24 24"
				fill="none"
				stroke="currentColor"
				strokeWidth="1.8"
				strokeLinecap="round"
				strokeLinejoin="round"
				aria-hidden="true"
			>
				<path className="ci-cud-top" d="m7 9 5-5 5 5" />
				<path className="ci-cud-bot" d="m7 15 5 5 5-5" />
			</svg>
		</span>
	);
}

/**
 * 长列表默认 20 项折叠 / 展开控制行（无框细线流，对齐 design/storybook.html `.ci-fold-row`）。
 */
export function ListFoldRow({
	expanded,
	totalCount,
	limit = DEFAULT_LIST_FOLD_LIMIT,
	onToggle,
}: {
	expanded: boolean;
	totalCount: number;
	limit?: number;
	onToggle: () => void;
}) {
	if (totalCount <= limit) return null;
	const hidden = totalCount - limit;
	return (
		<button type="button" className="ci-fold-row" aria-expanded={expanded} onClick={onToggle}>
			<span>{expanded ? `收起至前 ${limit} 条` : `展开其余 ${hidden} 条（共 ${totalCount} 条）`}</span>
			{expanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
		</button>
	);
}

const OVERVIEW_SKEL_BARS = [24, 36, 28, 50, 42, 20, 34, 30, 52, 82, 44, 96, 64, 112] as const;
const SESSION_SKEL_BARS = [28, 44, 36, 64, 52, 78, 66, 92, 42, 58, 72, 86] as const;

/**
 * 切日 / 切换会话无框几何骨架加载态（864px 脊线对齐，对齐 design/storybook.html `buildSkeleton`）。
 */
export function InsightsSkeleton({ topic }: { topic: "overview" | "composition" | "session" }) {
	if (topic === "composition") {
		return (
			<output className="ci-skel-view" aria-busy="true" aria-label="正在加载构成与工具">
				<div className="ci-dual-36">
					{[0, 1].map((col) => (
						<div key={col} className="ci-block-12">
							<div className="ci-skel-block" style={{ width: "104px", height: "24px" }} />
							<div className="ci-skel-block" style={{ width: "100%", height: "8px", borderRadius: "9999px" }} />
							{[0, 1, 2, 3].map((r) => (
								<div key={r} style={{ display: "flex", justifyContent: "space-between", padding: "6px 0" }}>
									<div className="ci-skel-block" style={{ width: "110px", height: "14px" }} />
									<div className="ci-skel-block" style={{ width: "86px", height: "14px" }} />
								</div>
							))}
						</div>
					))}
				</div>
				<div className="ci-block-12">
					<div className="ci-skel-block" style={{ width: "136px", height: "24px" }} />
					<div className="ci-div-full" />
					{[0, 1, 2, 3].map((r) => (
						<div
							key={r}
							style={{
								display: "flex",
								justifyContent: "space-between",
								alignItems: "center",
								height: "38px",
							}}
						>
							<div className="ci-skel-block" style={{ width: "210px", height: "16px" }} />
							<div className="ci-skel-block" style={{ width: "360px", height: "14px" }} />
						</div>
					))}
				</div>
			</output>
		);
	}

	if (topic === "session") {
		return (
			<output className="ci-skel-view" aria-busy="true" aria-label="正在加载会话明细">
				<div className="ci-block-14">
					<div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
						<div className="ci-skel-block" style={{ width: "180px", height: "32px" }} />
						<div className="ci-skel-block" style={{ width: "196px", height: "16px" }} />
					</div>
					<div className="ci-skel-block" style={{ width: "100%", height: "10px", borderRadius: "9999px" }} />
					<div className="ci-kpi-5">
						{[0, 1, 2, 3, 4].map((i) => (
							<Fragment key={i}>
								{i > 0 && <div className="ci-kpi-vdiv-41" />}
								<div className="ci-kpi-c">
									<div className="ci-skel-block" style={{ width: "64px", height: "14px" }} />
									<div className="ci-skel-block" style={{ width: "76px", height: "24px", marginTop: "4px" }} />
								</div>
							</Fragment>
						))}
					</div>
				</div>
				<div className="ci-block-12">
					<div className="ci-skel-block" style={{ width: "120px", height: "22px" }} />
					<div style={{ display: "flex", alignItems: "flex-end", gap: "8px", height: "124px", padding: "8px 0" }}>
						{SESSION_SKEL_BARS.map((h, i) => (
							<div
								key={`s-${i}-${h}`}
								className="ci-skel-block"
								style={{ flex: 1, height: `${h}px`, borderRadius: "3px 3px 0 0" }}
							/>
						))}
					</div>
				</div>
			</output>
		);
	}

	return (
		<output className="ci-skel-view" aria-busy="true" aria-label="正在加载上下文洞察">
			<div className="ci-kpi-4">
				{[0, 1, 2, 3].map((i) => (
					<Fragment key={i}>
						{i > 0 && <div className="ci-kpi-vdiv-54" />}
						<div className="ci-kpi-c">
							<div className="ci-skel-block" style={{ width: "72px", height: "14px" }} />
							<div className="ci-skel-block" style={{ width: "96px", height: "30px", marginTop: "4px" }} />
						</div>
					</Fragment>
				))}
			</div>
			<div className="ci-block-16">
				<div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
					<div className="ci-skel-block" style={{ width: "92px", height: "24px" }} />
					<div className="ci-skel-block" style={{ width: "148px", height: "28px" }} />
				</div>
				<div
					style={{
						display: "flex",
						alignItems: "flex-end",
						gap: "12px",
						height: "139px",
						padding: "0 6px 0 52px",
						borderBottom: "1px solid var(--border-subtle)",
					}}
				>
					{OVERVIEW_SKEL_BARS.map((h, i) => (
						<div
							key={`o-${i}-${h}`}
							className="ci-skel-block"
							style={{ flex: 1, maxWidth: "32px", height: `${h}px`, borderRadius: "3px 3px 0 0" }}
						/>
					))}
				</div>
			</div>
			<div className="ci-block-12">
				<div className="ci-skel-block" style={{ width: "112px", height: "24px" }} />
				<div className="ci-div-full" />
				{[0, 1, 2, 3].map((r) => (
					<div
						key={r}
						style={{
							display: "flex",
							justifyContent: "space-between",
							alignItems: "center",
							height: "42px",
							borderBottom: "1px solid var(--border-subtle)",
						}}
					>
						<div className="ci-skel-block" style={{ width: "220px", height: "16px" }} />
						<div className="ci-skel-block" style={{ width: "320px", height: "14px" }} />
					</div>
				))}
			</div>
		</output>
	);
}
