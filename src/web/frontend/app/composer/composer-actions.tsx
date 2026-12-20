import { Button } from "@heroui/react";
import { ArrowUp, Mic, Plus, Scissors, Square, X } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useCallback, useRef, useState } from "react";
import { IconSwap } from "../shell/icon-swap";
import { KbdFocusOverlay, type KeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { resolveToolbarNavKey } from "../shell/keyboard-navigation";
import { ActionTooltip } from "../shell/tooltip-group";
import type { VoiceUiPhase } from "../voice/use-voice-input";

export type ComposerVoiceActionProps = {
	phase: VoiceUiPhase;
	bars: [number, number, number, number, number];
	elapsedSecs: number;
	startedByHold: boolean;
	failedMessage: string;
	hotkeyLabel: string;
	disabled?: boolean;
	onToggle: () => void;
	onCancel: () => void;
	onRetry: () => void;
	onDismissRetry: () => void;
};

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
	const clearFooterKbd = useCallback(() => setFooterKbdActive(false), []);
	usePointerMutex(footerKbdActive, clearFooterKbd);

	function handleFooterKeyDown(event: KeyboardEvent<HTMLDivElement>) {
		if (event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (event.key === "Tab") {
			setFooterKbdActive(true);
			return;
		}
		const container = footerRef.current;
		if (!container) return;
		const buttons = Array.from(container.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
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

	return (
		<div
			ref={footerRef}
			role="toolbar"
			aria-label="输入框操作栏"
			className="composer-actions"
			data-kbd-active={footerKbdActive && footerActiveId !== null ? "true" : undefined}
			style={{ position: "relative" }}
			onKeyDown={handleFooterKeyDown}
			onFocus={(event) => {
				const container = footerRef.current;
				if (!container || !(event.target instanceof HTMLButtonElement)) return;
				const buttons = Array.from(container.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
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
			<div className="composer-left-tools">
				<Button
					variant="ghost"
					isIconOnly
					className="btn-icon xs-24 composer-icon"
					aria-label="添加图片"
					isDisabled={attachmentDisabled}
					onPress={() => fileInput.current?.click()}
				>
					<Plus size={15} aria-hidden="true" />
				</Button>
				{onCapture && (
					<Button
						variant="ghost"
						isIconOnly
						className="btn-icon xs-24 composer-icon"
						aria-label="框选截图"
						isDisabled={attachmentDisabled || captureDisabled}
						onPress={onCapture}
					>
						<Scissors size={14} className="capture-scissors-icon" aria-hidden="true" />
					</Button>
				)}
				{voice && (
					<Button
						variant="ghost"
						isIconOnly
						className={`btn-icon xs-24 composer-icon composer-voice-btn${voice.phase === "recording" || voice.phase === "starting" ? " is-recording" : ""}`}
						aria-label={
							voice.phase === "recording"
								? "停止录音（Esc 取消）"
								: voice.phase === "starting"
									? "正在打开麦克风（点击取消）"
									: voice.phase === "transcribing"
										? "正在转写语音…"
										: `语音输入（${voice.hotkeyLabel}）`
						}
						aria-pressed={voice.phase === "recording" || voice.phase === "starting"}
						isDisabled={
							voice.phase === "transcribing" ||
							(voice.disabled && voice.phase !== "recording" && voice.phase !== "starting")
						}
						onPress={voice.onToggle}
					>
						<Mic size={14} aria-hidden="true" />
					</Button>
				)}
			</div>
			{voice?.phase === "starting" && (
				<output className="composer-voice-pill" aria-live="polite">
					<span className="composer-voice-dot is-transcribing" aria-hidden="true" />
					<span className="composer-voice-hint">正在打开麦克风…</span>
					<button
						type="button"
						className="composer-voice-pill-close"
						aria-label="取消录音"
						onClick={voice.onCancel}
					>
						<X size={11} aria-hidden="true" />
					</button>
				</output>
			)}
			{voice?.phase === "recording" && (
				<output className="composer-voice-pill" aria-live="polite">
					<span className="composer-voice-dot is-recording" aria-hidden="true" />
					<span className="composer-voice-wave" aria-hidden="true">
						{(["b0", "b1", "b2", "b3", "b4"] as const).map((barKey, idx) => (
							<span
								key={barKey}
								className="composer-voice-bar"
								style={{ height: `${Math.round(3 + Math.min(1, Math.max(0, voice.bars[idx] ?? 0)) * 10)}px` }}
							/>
						))}
					</span>
					<span className="composer-voice-time">
						{String(Math.floor(voice.elapsedSecs / 60)).padStart(2, "0")}:
						{String(voice.elapsedSecs % 60).padStart(2, "0")}
					</span>
					<span className="composer-voice-hint">
						{voice.startedByHold ? "松开识别 · Esc 取消" : "再次点击结束 · Esc 取消"}
					</span>
					<button
						type="button"
						className="composer-voice-pill-close"
						aria-label="取消录音"
						onClick={voice.onCancel}
					>
						<X size={11} aria-hidden="true" />
					</button>
				</output>
			)}
			{voice?.phase === "transcribing" && (
				<output className="composer-voice-pill" aria-live="polite">
					<span className="composer-voice-dot is-transcribing" aria-hidden="true" />
					<span className="composer-voice-hint">正在识别…</span>
				</output>
			)}
			{voice?.phase === "failed_retry" && (
				<output className="composer-voice-pill is-error" aria-live="polite">
					<span className="composer-voice-err">{voice.failedMessage}</span>
					<ActionTooltip label={voice.failedMessage}>
						<button
							type="button"
							className="composer-voice-retry"
							disabled={voice.disabled}
							onClick={voice.onRetry}
						>
							重试
						</button>
					</ActionTooltip>
					<button
						type="button"
						className="composer-voice-pill-close"
						aria-label="关闭重试提示"
						onClick={voice.onDismissRetry}
					>
						<X size={11} aria-hidden="true" />
					</button>
				</output>
			)}
			<span className="composer-spacer" />
			{children}
			<Button
				isIconOnly
				isDisabled={submitDisabled}
				className="tier-1-btn-primary composer-send"
				data-stopping={stopping || undefined}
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
