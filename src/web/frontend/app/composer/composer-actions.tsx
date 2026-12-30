import { Button } from "@heroui/react";
import { ArrowUp, Mic, Plus, Scissors, Square } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { IconSwap } from "../shell/icon-swap";
import { KbdFocusOverlay, type KeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { resolveToolbarNavKey } from "../shell/keyboard-navigation";
import { ActionTooltip } from "../shell/tooltip-group";
import type { VoiceUiPhase } from "../voice/use-voice-input";

const VOICE_WAVE_KEYS = [
	"v00",
	"v01",
	"v02",
	"v03",
	"v04",
	"v05",
	"v06",
	"v07",
	"v08",
	"v09",
	"v10",
	"v11",
	"v12",
	"v13",
	"v14",
	"v15",
	"v16",
	"v17",
	"v18",
	"v19",
	"v20",
	"v21",
	"v22",
	"v23",
] as const;

function formatVoiceDuration(secs: number): string {
	const safe = Math.max(0, Math.floor(secs));
	return `${String(Math.floor(safe / 60)).padStart(2, "0")}:${String(safe % 60).padStart(2, "0")}`;
}

export type ComposerVoiceActionProps = {
	phase: VoiceUiPhase;
	bars: readonly number[];
	elapsedSecs: number;
	hotkeyLabel: string;
	disabled?: boolean;
	onToggle: () => void;
	onStopCutoff: () => void;
};

function useWindowMotionActive(): boolean {
	const [active, setActive] = useState(() =>
		typeof document === "undefined" ? true : document.visibilityState === "visible" && document.hasFocus(),
	);
	useEffect(() => {
		const sync = () => setActive(document.visibilityState === "visible" && document.hasFocus());
		window.addEventListener("focus", sync);
		window.addEventListener("blur", sync);
		document.addEventListener("visibilitychange", sync);
		return () => {
			window.removeEventListener("focus", sync);
			window.removeEventListener("blur", sync);
			document.removeEventListener("visibilitychange", sync);
		};
	}, []);
	return active;
}

export function ComposerActions({
	attachmentDisabled,
	captureDisabled,
	children,
	kbdStyle,
	onAttach,
	onCapture,
	onSubmit,
	stopping,
	submitDisabled,
	submitLabel,
	voice,
}: {
	attachmentDisabled: boolean;
	captureDisabled?: boolean;
	children: ReactNode;
	kbdStyle: KeyboardFocusStyle;
	onAttach: (files: File[]) => void;
	onCapture?: () => void;
	onSubmit: () => void;
	stopping: boolean;
	submitDisabled: boolean;
	submitLabel: string;
	voice?: ComposerVoiceActionProps;
}) {
	const fileInput = useRef<HTMLInputElement>(null);
	const footerRef = useRef<HTMLDivElement>(null);
	const footerItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const [footerKbdActive, setFooterKbdActive] = useState(false);
	const [footerActiveId, setFooterActiveId] = useState<string | null>(null);
	const [composerWidth, setComposerWidth] = useState(600);
	const clearFooterKbd = useCallback(() => setFooterKbdActive(false), []);
	usePointerMutex(footerKbdActive, clearFooterKbd);
	const windowActive = useWindowMotionActive();

	useLayoutEffect(() => {
		const el = footerRef.current;
		if (!el) return;
		const target = el.closest<HTMLElement>(".composer") ?? el;
		const sync = () => {
			const w = target.getBoundingClientRect().width;
			if (w > 0) setComposerWidth(w);
		};
		sync();
		if (typeof ResizeObserver !== "function") return;
		const observer = new ResizeObserver(sync);
		observer.observe(target);
		return () => observer.disconnect();
	}, []);
	const isNarrowFooter = composerWidth <= 460;
	const narrowVoiceWave = composerWidth < 520;
	const showVoiceStatusText = composerWidth >= 420;

	function activeToolbarButtons(container: HTMLDivElement): HTMLButtonElement[] {
		return Array.from(container.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")).filter(
			(btn) =>
				!btn.closest('[inert], [aria-hidden="true"], [aria-disabled="true"]') && btn.getClientRects().length > 0,
		);
	}

	function handleFooterKeyDown(event: KeyboardEvent<HTMLDivElement>) {
		if (event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (event.key === "Tab") {
			setFooterKbdActive(true);
			return;
		}
		const container = footerRef.current;
		if (!container) return;
		const buttons = activeToolbarButtons(container);
		if (!buttons.length) return;
		const curIdx = buttons.indexOf(document.activeElement as HTMLButtonElement);
		if (curIdx < 0) return;
		const nextIdx = resolveToolbarNavKey(
			{
				key: event.key,
				defaultPrevented: event.defaultPrevented,
				isComposing: event.nativeEvent.isComposing,
				keyCode: event.keyCode,
				ctrlKey: event.ctrlKey,
				metaKey: event.metaKey,
				altKey: event.altKey,
				shiftKey: event.shiftKey,
			},
			curIdx,
			buttons.length,
		);
		if (nextIdx === null || nextIdx === curIdx) return;
		event.preventDefault();
		const target = buttons[nextIdx];
		if (!target) return;
		const key = `footer-${nextIdx}`;
		footerItemRefs.current.set(key, target);
		setFooterKbdActive(true);
		setFooterActiveId(key);
		target.focus({ preventScroll: true });
	}

	const voicePhase: VoiceUiPhase = voice?.phase ?? "idle";
	const isRecording = voicePhase === "recording";
	const isFlushing = voicePhase === "flushing";
	const isPolishing = voicePhase === "polishing";
	const showMicLoader = isFlushing || isPolishing;
	const voiceBlocksSubmit = isRecording || isFlushing;

	useLayoutEffect(() => {
		const footer = footerRef.current;
		const active = document.activeElement;
		if (footer && active && footer.contains(active) && active.closest("[inert]")) {
			footer
				.querySelector<HTMLButtonElement>(isRecording ? ".composer-voice-close" : ".composer-voice-btn")
				?.focus({ preventScroll: true });
		}
	}, [isRecording]);

	return (
		<div
			ref={footerRef}
			role="toolbar"
			aria-label="输入框操作栏"
			className="composer-actions"
			data-narrow={isNarrowFooter ? "true" : undefined}
			data-voice-compact={narrowVoiceWave ? "true" : undefined}
			data-voice-state={voicePhase}
			data-voice-paused={!windowActive || undefined}
			data-kbd-active={footerKbdActive && footerActiveId !== null ? "true" : undefined}
			style={{ position: "relative" }}
			onKeyDown={handleFooterKeyDown}
			onFocus={(event) => {
				const container = footerRef.current;
				if (!container || !(event.target instanceof HTMLButtonElement)) return;
				const buttons = activeToolbarButtons(container);
				const idx = buttons.indexOf(event.target);
				if (idx >= 0) {
					const key = `footer-${idx}`;
					footerItemRefs.current.set(key, event.target);
					setFooterActiveId(key);
					if (event.target.matches(":focus-visible")) setFooterKbdActive(true);
				}
			}}
			onBlur={(event) => {
				const next = event.relatedTarget;
				if (next instanceof Node && footerRef.current?.contains(next)) return;
				setFooterActiveId(null);
				setFooterKbdActive(false);
			}}
		>
			<input
				ref={fileInput}
				className="visually-hidden"
				type="file"
				tabIndex={-1}
				accept="image/png,image/jpeg,image/gif,image/webp"
				multiple
				aria-label="选择图片"
				onChange={(event) => {
					onAttach([...(event.target.files ?? [])]);
					event.target.value = "";
				}}
			/>
			<div className="composer-left-morph">
				<div
					className="composer-left-tools"
					aria-hidden={isRecording || undefined}
					inert={isRecording || undefined}
				>
					<span className="composer-tool-item" data-idx="0">
						<ActionTooltip label="添加图片附件">
							<Button
								variant="ghost"
								isIconOnly
								className="btn-icon xs-24 composer-icon"
								aria-label="添加图片"
								isDisabled={attachmentDisabled}
								onPress={() => fileInput.current?.click()}
							>
								<Plus size={16} aria-hidden="true" />
							</Button>
						</ActionTooltip>
					</span>
					{onCapture && (
						<span className="composer-tool-item" data-idx="1">
							<ActionTooltip label="框选截图">
								<Button
									variant="ghost"
									isIconOnly
									className="btn-icon xs-24 composer-icon"
									aria-label="框选截图"
									isDisabled={attachmentDisabled || captureDisabled}
									onPress={onCapture}
								>
									<Scissors size={16} className="capture-scissors-icon" aria-hidden="true" />
								</Button>
							</ActionTooltip>
						</span>
					)}
					{voice && (
						<span className="composer-tool-item" data-idx="2">
							<ActionTooltip
								label={
									isPolishing ? "正在整理文本" : isFlushing ? "正在识别" : `语音输入（${voice.hotkeyLabel}）`
								}
							>
								<Button
									variant="ghost"
									isIconOnly
									className="btn-icon xs-24 composer-icon composer-voice-btn"
									aria-label={
										isPolishing
											? "正在整理文本"
											: isFlushing
												? "正在识别"
												: `语音输入（${voice.hotkeyLabel}）`
									}
									isDisabled={voice.disabled && !showMicLoader}
									onPress={voice.onToggle}
								>
									<span className="composer-mic-swap">
										<span className="composer-mic-ico" aria-hidden="true">
											<Mic size={16} />
										</span>
										<span className="composer-mic-loader" aria-hidden="true">
											<svg
												className="composer-mic-ring-spin"
												width="16"
												height="16"
												viewBox="0 0 14 14"
												aria-hidden="true"
											>
												<circle
													cx="7"
													cy="7"
													r="5.5"
													fill="none"
													stroke="var(--border-strong)"
													strokeWidth="2"
												/>
												<circle
													cx="7"
													cy="7"
													r="5.5"
													fill="none"
													stroke="var(--accent-solid)"
													strokeWidth="2"
													strokeDasharray="10.4 24.2"
													strokeLinecap="round"
													transform="rotate(-90 7 7)"
												/>
											</svg>
										</span>
									</span>
								</Button>
							</ActionTooltip>
						</span>
					)}
					{!isRecording && showMicLoader && showVoiceStatusText && (
						<span className="composer-voice-status-text cjk">{isPolishing ? "正在整理文本…" : "正在识别…"}</span>
					)}
				</div>
				{voice && (
					<output
						className="composer-voice-rail"
						aria-live="polite"
						aria-hidden={!isRecording || undefined}
						inert={!isRecording || undefined}
					>
						<span className="composer-voice-clock">
							<span className="composer-voice-dot" aria-hidden="true">
								<span className="composer-voice-dot-halo" />
								<span className="composer-voice-dot-core" />
							</span>
							<span className="composer-voice-time">{formatVoiceDuration(voice.elapsedSecs)}</span>
						</span>
						<span className="composer-voice-divider" aria-hidden="true" />
						<span className="composer-voice-wave" aria-hidden="true">
							{(narrowVoiceWave ? VOICE_WAVE_KEYS.slice(-10) : VOICE_WAVE_KEYS).map((barKey, idx, keys) => {
								const barIdx = narrowVoiceWave ? Math.max(0, voice.bars.length - keys.length) + idx : idx;
								const h = Math.round(3 + Math.min(1, Math.max(0, voice.bars[barIdx] ?? 0)) * 15);
								const lvl = h <= 4 ? "low" : h <= 9 ? "mid" : "high";
								return (
									<span
										key={barKey}
										className="composer-voice-bar"
										data-lvl={lvl}
										style={{ transform: `scaleY(${(h / 18).toFixed(3)})` }}
									/>
								);
							})}
						</span>
						<button
							type="button"
							className="btn-icon xs-24 composer-voice-close"
							aria-label="停止录音（Esc）"
							onClick={voice.onStopCutoff}
						>
							<span className="composer-voice-stop-square" aria-hidden="true" />
						</button>
					</output>
				)}
			</div>
			{children}
			<Button
				isIconOnly
				isDisabled={submitDisabled}
				className="tier-1-btn-primary composer-send"
				data-stopping={stopping || undefined}
				data-voice-disabled={voiceBlocksSubmit || undefined}
				aria-label={submitLabel}
				onPress={onSubmit}
			>
				<IconSwap
					active={stopping}
					size={14}
					idle={<ArrowUp size={14} aria-hidden="true" />}
					swapped={<Square size={12} fill="currentColor" aria-hidden="true" />}
				/>
			</Button>
			<KbdFocusOverlay
				containerRef={footerRef}
				itemRefs={footerItemRefs}
				targetId={footerKbdActive ? footerActiveId : null}
				style={kbdStyle}
				railPlacement="bottom"
				bracketOutset={3}
			/>
		</div>
	);
}
