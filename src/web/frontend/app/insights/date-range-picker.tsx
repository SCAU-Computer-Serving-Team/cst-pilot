import { Calendar, ChevronDown, ChevronLeft, ChevronRight } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CustomCheckbox } from "../shell/custom-checkbox";
import { parseSlashOrIsoDate } from "./evolution-helpers";
import {
	fmtDateSlash,
	fmtRangeTriggerLabel,
	fmtRangeTriggerParts,
	normalizeYmd,
	shiftLocalYmd,
	todayLocalYmd,
} from "./format";

export interface DateRangeSelection {
	from: string | null;
	to: string | null;
	date: string | null;
}

interface DateRangePickerProps {
	value: DateRangeSelection;
	onChange: (next: DateRangeSelection) => void;
	loading?: boolean;
}

const WEEKDAYS = ["一", "二", "三", "四", "五", "六", "日"] as const;

interface PresetDef {
	key: string;
	label: string;
	resolve: (today: string) => { from: string | null; to: string | null };
}

const PRESETS: readonly PresetDef[] = [
	{ key: "today", label: "今天", resolve: (today) => ({ from: today, to: today }) },
	{
		key: "yesterday",
		label: "昨天",
		resolve: (today) => {
			const y = shiftLocalYmd(today, -1);
			return { from: y, to: y };
		},
	},
	{ key: "7d", label: "近 7 天", resolve: (today) => ({ from: shiftLocalYmd(today, -6), to: today }) },
	{ key: "14d", label: "近 14 天", resolve: (today) => ({ from: shiftLocalYmd(today, -13), to: today }) },
	{ key: "30d", label: "近 30 天", resolve: (today) => ({ from: shiftLocalYmd(today, -29), to: today }) },
	{ key: "all", label: "全部", resolve: () => ({ from: null, to: null }) },
];

function parseYmd(ymd: string): { year: number; month: number } {
	const [y, m] = ymd.split("-").map(Number);
	return { year: y || new Date().getFullYear(), month: (m || 1) - 1 };
}

function formatYmd(year: number, monthZero: number, day: number): string {
	return `${year}-${String(monthZero + 1).padStart(2, "0")}-${String(day).padStart(2, "0")}`;
}

export function DateRangePicker({ value, onChange, loading = false }: DateRangePickerProps) {
	const [open, setOpen] = useState(false);
	const wrapRef = useRef<HTMLDivElement>(null);
	const triggerRef = useRef<HTMLButtonElement>(null);
	const calGridRef = useRef<HTMLDivElement>(null);
	const today = todayLocalYmd();

	const initialMonth = parseYmd(value.to ?? value.date ?? today);
	const [viewYear, setViewYear] = useState<number>(initialMonth.year);
	const [viewMonth, setViewMonth] = useState<number>(initialMonth.month);
	const [draftFrom, setDraftFrom] = useState<string>(value.date ?? value.from ?? "");
	const [draftTo, setDraftTo] = useState<string>(value.date ?? value.to ?? "");
	const [fromText, setFromText] = useState<string>(() =>
		(value.date ?? value.from) ? fmtDateSlash(value.date ?? value.from ?? "") : "",
	);
	const [toText, setToText] = useState<string>(() =>
		(value.date ?? value.to) ? fmtDateSlash(value.date ?? value.to ?? "") : "",
	);
	const [untilNow, setUntilNow] = useState<boolean>(!value.to && !value.date);

	const syncDraftFromValue = useCallback(() => {
		const curToday = todayLocalYmd();
		const f = value.date ?? value.from ?? "";
		const t = value.date ?? value.to ?? "";
		setDraftFrom(f);
		setDraftTo(t);
		setFromText(f ? fmtDateSlash(f) : "");
		setToText(t ? fmtDateSlash(t) : "");
		setUntilNow(!t);
		const m = parseYmd(t || f || curToday);
		setViewYear(m.year);
		setViewMonth(m.month);
	}, [value.date, value.from, value.to]);

	useEffect(() => {
		if (!open) return;
		syncDraftFromValue();
	}, [open, syncDraftFromValue]);

	const [closing, setClosing] = useState(false);
	const closeTimerRef = useRef<number | null>(null);

	const closePopover = useCallback(() => {
		if (!open) return;
		const reducedMotion =
			typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
		if (reducedMotion) {
			if (closeTimerRef.current != null) {
				window.clearTimeout(closeTimerRef.current);
				closeTimerRef.current = null;
			}
			setClosing(false);
			setOpen(false);
			return;
		}
		if (closing) return;
		setClosing(true);
		closeTimerRef.current = window.setTimeout(() => {
			closeTimerRef.current = null;
			setClosing(false);
			setOpen(false);
		}, 150);
	}, [open, closing]);

	useEffect(() => {
		return () => {
			if (closeTimerRef.current != null) {
				window.clearTimeout(closeTimerRef.current);
				closeTimerRef.current = null;
			}
		};
	}, []);

	useEffect(() => {
		if (!open) return;
		const onKey = (ev: KeyboardEvent) => {
			if (ev.key === "Escape") {
				closePopover();
				triggerRef.current?.focus();
			}
		};
		const onDown = (ev: MouseEvent) => {
			if (wrapRef.current && !wrapRef.current.contains(ev.target as Node)) {
				closePopover();
			}
		};
		window.addEventListener("keydown", onKey);
		window.addEventListener("mousedown", onDown);
		return () => {
			window.removeEventListener("keydown", onKey);
			window.removeEventListener("mousedown", onDown);
		};
	}, [open, closePopover]);

	const cells = useMemo(() => {
		const first = new Date(viewYear, viewMonth, 1);
		const lead = (first.getDay() + 6) % 7;
		const daysInMonth = new Date(viewYear, viewMonth + 1, 0).getDate();
		const prevMonthDays = new Date(viewYear, viewMonth, 0).getDate();
		const out: { ymd: string; day: number; muted: boolean }[] = [];
		for (let i = lead - 1; i >= 0; i--) {
			const prevDate = new Date(viewYear, viewMonth - 1, prevMonthDays - i);
			out.push({
				ymd: formatYmd(prevDate.getFullYear(), prevDate.getMonth(), prevDate.getDate()),
				day: prevDate.getDate(),
				muted: true,
			});
		}
		for (let d = 1; d <= daysInMonth; d++) {
			out.push({ ymd: formatYmd(viewYear, viewMonth, d), day: d, muted: false });
		}
		let nextDay = 1;
		while (out.length < 42) {
			const nextDate = new Date(viewYear, viewMonth + 1, nextDay++);
			out.push({
				ymd: formatYmd(nextDate.getFullYear(), nextDate.getMonth(), nextDate.getDate()),
				day: nextDate.getDate(),
				muted: true,
			});
		}
		return out;
	}, [viewYear, viewMonth]);

	const activePreset = useMemo(() => {
		const normFrom = normalizeYmd(draftFrom);
		const normTo = untilNow ? null : normalizeYmd(draftTo);
		for (const p of PRESETS) {
			const resolved = p.resolve(today);
			if (resolved.from === normFrom && resolved.to === normTo) {
				return p.key;
			}
		}
		return "";
	}, [draftFrom, draftTo, untilNow, today]);

	const handleSelectDay = (ymd: string) => {
		setUntilNow(false);
		if (!draftFrom || (draftFrom && draftTo)) {
			setDraftFrom(ymd);
			setDraftTo("");
			setFromText(fmtDateSlash(ymd));
			setToText("");
		} else if (ymd < draftFrom) {
			setDraftTo(draftFrom);
			setDraftFrom(ymd);
			setFromText(fmtDateSlash(ymd));
			setToText(fmtDateSlash(draftFrom));
		} else {
			setDraftTo(ymd);
			setToText(fmtDateSlash(ymd));
		}
	};

	const shiftMonth = (delta: number) => {
		const dt = new Date(viewYear, viewMonth + delta, 1);
		setViewYear(dt.getFullYear());
		setViewMonth(dt.getMonth());
		const reducedMotion =
			typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
		const grid = calGridRef.current;
		if (!reducedMotion && grid && typeof grid.animate === "function") {
			for (const anim of grid.getAnimations()) anim.cancel();
			grid.animate(
				[
					{ opacity: 0.25, transform: `translateX(${delta > 0 ? 10 : -10}px)` },
					{ opacity: 1, transform: "translateX(0)" },
				],
				{ duration: 160, easing: "cubic-bezier(0.22, 1, 0.36, 1)" },
			);
		}
	};

	const applyPreset = (preset: PresetDef) => {
		const resolved = preset.resolve(today);
		setDraftFrom(resolved.from ?? "");
		setDraftTo(resolved.to ?? "");
		setFromText(resolved.from ? fmtDateSlash(resolved.from) : "");
		setToText(resolved.to ? fmtDateSlash(resolved.to) : "");
		setUntilNow(resolved.to === null);
		const m = parseYmd(resolved.to ?? resolved.from ?? today);
		setViewYear(m.year);
		setViewMonth(m.month);
		onChange({ from: resolved.from, to: resolved.to, date: null });
		closePopover();
	};

	const handleApply = () => {
		const trimmedFrom = fromText.trim();
		const trimmedTo = toText.trim();
		let f: string | null = null;
		if (trimmedFrom) {
			const parsedFrom = parseSlashOrIsoDate(trimmedFrom);
			if (!parsedFrom) return;
			f = parsedFrom;
		}
		let t: string | null = null;
		if (!untilNow) {
			if (trimmedTo) {
				const parsedTo = parseSlashOrIsoDate(trimmedTo);
				if (!parsedTo) return;
				t = parsedTo;
			} else {
				t = f;
			}
		}
		if (f && t && f > t) {
			[f, t] = [t, f];
		}
		onChange({ from: f, to: t, date: null });
		closePopover();
	};

	const handleReset = () => {
		const defaultPreset = PRESETS.find((p) => p.key === "30d") ?? PRESETS[0];
		applyPreset(defaultPreset);
	};

	const triggerParts = fmtRangeTriggerParts(value.from, value.to, value.date);

	return (
		<div className="ci-date-wrap" ref={wrapRef}>
			<button
				ref={triggerRef}
				type="button"
				className="ci-date-trigger"
				aria-label={`日期区间：${fmtRangeTriggerLabel(value.from, value.to, value.date)}`}
				data-open={open && !closing ? "true" : "false"}
				data-loading={loading ? "true" : "false"}
				aria-expanded={open && !closing}
				aria-haspopup="dialog"
				onClick={() => {
					if (open && !closing) {
						closePopover();
					} else {
						if (closeTimerRef.current != null) {
							window.clearTimeout(closeTimerRef.current);
							closeTimerRef.current = null;
						}
						syncDraftFromValue();
						setClosing(false);
						setOpen(true);
					}
				}}
			>
				<span className="ci-date-cal-icon" aria-hidden="true">
					<Calendar size={12} />
				</span>
				<span className="ci-date-spin" aria-hidden="true">
					<svg viewBox="0 0 16 16" width="12" height="12" fill="none" aria-hidden="true">
						<circle cx="8" cy="8" r="5.5" stroke="currentColor" strokeOpacity="0.22" strokeWidth="1.8" />
						<path d="M8 2.5A5.5 5.5 0 0 1 13.5 8" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
					</svg>
				</span>
				<span style={{ fontWeight: 500 }}>{triggerParts.prefix}</span>
				{triggerParts.range && (
					<>
						<span className="ci-muted">·</span>
						<span className="ci-secondary">{triggerParts.range}</span>
					</>
				)}
				<span className="ci-chev" aria-hidden="true">
					<ChevronDown size={12} />
				</span>
			</button>
			{open && (
				<div
					className="ci-date-pop"
					data-state={closing ? "closing" : "open"}
					role="dialog"
					aria-label="选择日期区间"
				>
					<div className="ci-presets">
						{PRESETS.map((p) => (
							<button
								key={p.key}
								type="button"
								className="ci-preset-btn"
								data-active={activePreset === p.key ? "true" : "false"}
								aria-pressed={activePreset === p.key}
								onClick={() => applyPreset(p)}
							>
								{p.label}
							</button>
						))}
					</div>
					<div className="ci-date-div" aria-hidden="true" />
					<div className="ci-cal-head">
						<button type="button" className="ci-cal-nav" aria-label="上一月" onClick={() => shiftMonth(-1)}>
							<ChevronLeft size={14} aria-hidden="true" />
						</button>
						<span className="ci-cal-month">
							{viewYear} 年 {viewMonth + 1} 月
						</span>
						<button type="button" className="ci-cal-nav" aria-label="下一月" onClick={() => shiftMonth(1)}>
							<ChevronRight size={14} aria-hidden="true" />
						</button>
					</div>
					<div ref={calGridRef} className="ci-cal-grid">
						{WEEKDAYS.map((w) => (
							<span key={w} className="ci-cal-wd">
								{w}
							</span>
						))}
						{cells.map((c) => {
							const effectiveTo = draftFrom ? (untilNow ? today : draftTo || draftFrom) : draftTo;
							const isEdge =
								(draftFrom !== "" && c.ymd === draftFrom) || (effectiveTo !== "" && c.ymd === effectiveTo);
							const inRange =
								draftFrom !== "" && effectiveTo !== "" && c.ymd >= draftFrom && c.ymd <= effectiveTo;
							return (
								<button
									key={c.ymd}
									type="button"
									className="ci-cal-day"
									data-muted={c.muted ? "true" : "false"}
									data-in-range={inRange && !isEdge ? "true" : "false"}
									data-edge={isEdge ? "true" : "false"}
									onClick={() => handleSelectDay(c.ymd)}
								>
									{c.day}
								</button>
							);
						})}
					</div>
					<div className="ci-date-div" aria-hidden="true" />
					<div className="ci-date-inputs">
						<input
							type="text"
							inputMode="numeric"
							className="ci-date-input"
							aria-label="开始日期"
							placeholder="YYYY/MM/DD"
							value={fromText}
							onChange={(ev) => {
								const raw = ev.target.value;
								setFromText(raw);
								if (!raw.trim()) {
									setDraftFrom("");
									return;
								}
								const parsed = parseSlashOrIsoDate(raw);
								if (parsed) {
									setDraftFrom(parsed);
									const m = parseYmd(parsed);
									setViewYear(m.year);
									setViewMonth(m.month);
								}
							}}
							onBlur={() => {
								const parsed = parseSlashOrIsoDate(fromText);
								if (parsed) setFromText(fmtDateSlash(parsed));
							}}
							onKeyDown={(ev) => {
								if (ev.key === "Enter") handleApply();
							}}
						/>
						<span className="ci-date-sep" aria-hidden="true">
							–
						</span>
						<input
							type="text"
							inputMode="numeric"
							className="ci-date-input"
							aria-label="结束日期"
							placeholder="YYYY/MM/DD"
							value={untilNow ? fmtDateSlash(today) : toText}
							disabled={untilNow}
							onChange={(ev) => {
								const raw = ev.target.value;
								setToText(raw);
								if (!raw.trim()) {
									setDraftTo("");
									return;
								}
								const parsed = parseSlashOrIsoDate(raw);
								if (parsed) {
									setDraftTo(parsed);
									const m = parseYmd(parsed);
									setViewYear(m.year);
									setViewMonth(m.month);
								}
							}}
							onBlur={() => {
								const parsed = parseSlashOrIsoDate(toText);
								if (parsed) setToText(fmtDateSlash(parsed));
							}}
							onKeyDown={(ev) => {
								if (ev.key === "Enter") handleApply();
							}}
						/>
					</div>
					<div className="ci-date-foot">
						<div className="ci-check-label">
							<CustomCheckbox
								id="ci-date-until-now"
								checked={untilNow}
								label="截至当前"
								onChange={(checked) => {
									setUntilNow(checked);
									if (checked) {
										setDraftTo("");
										setToText("");
									}
								}}
							/>
							<label htmlFor="ci-date-until-now" className="cjk">
								截至当前
							</label>
						</div>
						<div className="ci-btn-row">
							<button type="button" className="ci-btn-ghost" onClick={handleReset}>
								重置
							</button>
							<button type="button" className="ci-btn-primary" onClick={handleApply}>
								应用
							</button>
						</div>
					</div>
				</div>
			)}
		</div>
	);
}
