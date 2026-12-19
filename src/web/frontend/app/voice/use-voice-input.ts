import { useCallback, useEffect, useRef, useState } from "react";
import { cacheSetting, invalidateSetting, loadSetting, settingGeneration } from "../data/settings-resource-cache";
import { useGlobalEvents } from "../data/web-state";
import { useSettingsResource } from "../settings/use-settings-resource";
import { hasActiveBlockingModal, hasActiveBlockingPopover } from "../shell/input-shortcuts";
import {
	type BrowserVoiceCaptureHandle,
	type CapturedBrowserAudio,
	effectiveWebMicrophoneId,
	startBrowserVoiceCapture,
	transcribeVoicePcm16,
	type VoiceSettingsPayload,
} from "./voice-audio";
import { formatVoiceHotkeyLabel, matchesVoiceHotkeyDown, matchesVoiceHotkeyUp } from "./voice-hotkey";

export type VoiceUiPhase = "idle" | "starting" | "recording" | "transcribing" | "failed_retry";

const DEFAULT_BARS: [number, number, number, number, number] = [0.18, 0.24, 0.3, 0.24, 0.18];

export function useVoiceInput({
	disabled,
	draftKey,
	onInsertText,
	onNotice,
	onError,
}: {
	disabled: boolean;
	draftKey: string;
	onInsertText: (text: string) => void;
	onNotice: (message: string) => void;
	onError: (message: string) => void;
}) {
	const voiceResource = useSettingsResource<VoiceSettingsPayload>("/api/settings/voice");
	const [phase, setPhase] = useState<VoiceUiPhase>("idle");
	const [bars, setBars] = useState<[number, number, number, number, number]>(DEFAULT_BARS);
	const [elapsedSecs, setElapsedSecs] = useState(0);
	const [startedByHold, setStartedByHold] = useState(false);
	const [failedMessage, setFailedMessage] = useState("");
	const [missingPackOpen, setMissingPackOpen] = useState(false);

	const mountedRef = useRef(true);
	const disabledRef = useRef(disabled);
	disabledRef.current = disabled;
	const phaseRef = useRef<VoiceUiPhase>("idle");
	phaseRef.current = phase;
	const startedByHoldRef = useRef(false);
	startedByHoldRef.current = startedByHold;
	const captureRef = useRef<BrowserVoiceCaptureHandle | null>(null);
	const failedAudioRef = useRef<CapturedBrowserAudio | null>(null);
	const timerRef = useRef<number | null>(null);
	const startedAtRef = useRef(0);
	const hotkeyDownRef = useRef(false);
	const pressedCodeRef = useRef<string | null>(null);
	const lastMeterAtRef = useRef(0);
	const opSeqRef = useRef(0);
	const startAbortRef = useRef<AbortController | null>(null);
	const transcribeAbortRef = useRef<AbortController | null>(null);

	const onInsertRef = useRef(onInsertText);
	onInsertRef.current = onInsertText;
	const onNoticeRef = useRef(onNotice);
	onNoticeRef.current = onNotice;
	const onErrorRef = useRef(onError);
	onErrorRef.current = onError;

	const payloadRef = useRef<VoiceSettingsPayload | undefined>(voiceResource.data);
	payloadRef.current = voiceResource.data;

	useEffect(() => {
		mountedRef.current = true;
		return () => {
			mountedRef.current = false;
		};
	}, []);

	const refreshVoiceSettings = useCallback(() => {
		invalidateSetting("/api/settings/voice");
		void loadSetting<VoiceSettingsPayload>("/api/settings/voice", { background: true }).catch(() => {});
	}, []);

	useGlobalEvents((name, raw) => {
		if (name === "open" || name === "reset") {
			refreshVoiceSettings();
			return;
		}
		if (name !== "state") return;
		try {
			const parsed = JSON.parse(raw?.data ?? "null");
			if (parsed?.type === "voice_changed" && parsed.package) {
				if (payloadRef.current) {
					cacheSetting("/api/settings/voice", {
						...payloadRef.current,
						package: parsed.package,
					});
				} else {
					refreshVoiceSettings();
				}
			} else if (parsed?.type === "settings_changed" && parsed.scope === "voice") {
				refreshVoiceSettings();
			} else if (parsed?.type === "mode_changed" && parsed.mode && parsed.mode !== "web_active") {
				// Immediately drop mic/recording if session switches back to desktop app.
				cancelAllRef.current();
			}
		} catch {
			// Ignore malformed SSE payloads.
		}
	});

	const clearTimer = useCallback(() => {
		if (timerRef.current !== null) {
			window.clearInterval(timerRef.current);
			timerRef.current = null;
		}
	}, []);

	const cancelAll = useCallback(() => {
		opSeqRef.current++;
		clearTimer();
		startAbortRef.current?.abort();
		startAbortRef.current = null;
		transcribeAbortRef.current?.abort();
		transcribeAbortRef.current = null;
		hotkeyDownRef.current = false;
		pressedCodeRef.current = null;
		const handle = captureRef.current;
		captureRef.current = null;
		handle?.cancel();
		failedAudioRef.current = null;
		if (mountedRef.current) {
			setFailedMessage("");
			setBars(DEFAULT_BARS);
			setElapsedSecs(0);
			setStartedByHold(false);
			if (phaseRef.current !== "idle") {
				setPhase("idle");
			}
		}
	}, [clearTimer]);

	const cancelAllRef = useRef(cancelAll);
	cancelAllRef.current = cancelAll;

	const cancelRecording = useCallback(() => {
		const wasActive = phaseRef.current === "starting" || phaseRef.current === "recording";
		if (!wasActive) return false;
		opSeqRef.current++;
		clearTimer();
		startAbortRef.current?.abort();
		startAbortRef.current = null;
		hotkeyDownRef.current = false;
		pressedCodeRef.current = null;
		const handle = captureRef.current;
		captureRef.current = null;
		handle?.cancel();
		if (mountedRef.current) {
			setPhase("idle");
			setBars(DEFAULT_BARS);
			setElapsedSecs(0);
			setStartedByHold(false);
		}
		return true;
	}, [clearTimer]);

	// Cancel all voice work (starting, recording, transcribing, retry buffer) on draft switch or unmount.
	useEffect(() => {
		void draftKey;
		cancelAll();
		return () => {
			cancelAll();
		};
	}, [draftKey, cancelAll]);

	// Cancel starting/recording immediately if composer becomes disabled (e.g. sending/busy/standby).
	useEffect(() => {
		if (disabled && (phaseRef.current === "starting" || phaseRef.current === "recording")) {
			cancelRecording();
		}
	}, [disabled, cancelRecording]);

	const submitAudio = useCallback(async (audio: CapturedBrowserAudio, opId: number) => {
		if (!mountedRef.current || opSeqRef.current !== opId) return;
		setPhase("transcribing");
		setFailedMessage("");
		failedAudioRef.current = null;
		const abort = new AbortController();
		transcribeAbortRef.current = abort;
		try {
			const result = await transcribeVoicePcm16(audio.pcm16Bytes, audio.sampleRate, abort.signal);
			if (!mountedRef.current || opSeqRef.current !== opId || abort.signal.aborted) return;
			transcribeAbortRef.current = null;
			const clean = result.text.trim();
			setPhase("idle");
			if (!result.speechDetected || !clean) {
				onNoticeRef.current("未检测到有效语音。");
			} else {
				onInsertRef.current(clean);
			}
		} catch (cause) {
			if (!mountedRef.current || opSeqRef.current !== opId || abort.signal.aborted) return;
			transcribeAbortRef.current = null;
			const msg = cause instanceof Error ? cause.message : "语音识别失败，请重试。";
			failedAudioRef.current = audio;
			setFailedMessage(msg);
			setPhase("failed_retry");
		}
	}, []);

	const stopAndTranscribe = useCallback(
		async (expectedOpId?: number) => {
			clearTimer();
			const opId = expectedOpId ?? opSeqRef.current;
			const handle = captureRef.current;
			captureRef.current = null;
			if (!handle || opSeqRef.current !== opId) return;
			setStartedByHold(false);
			try {
				const audio = await handle.stop();
				if (!mountedRef.current || opSeqRef.current !== opId) return;
				if (audio.pcm16Bytes.length === 0 || audio.durationMs < 250) {
					setPhase("idle");
					onNoticeRef.current("录音时间过短，已忽略。");
					return;
				}
				await submitAudio(audio, opId);
			} catch (cause) {
				if (!mountedRef.current || opSeqRef.current !== opId) return;
				setPhase("idle");
				onErrorRef.current(cause instanceof Error ? cause.message : "录音结束异常。");
			}
		},
		[clearTimer, submitAudio],
	);

	const beginRecording = useCallback(
		async (isHold: boolean) => {
			if (
				disabledRef.current ||
				phaseRef.current === "starting" ||
				phaseRef.current === "recording" ||
				phaseRef.current === "transcribing"
			) {
				return;
			}
			const opId = ++opSeqRef.current;
			const abort = new AbortController();
			startAbortRef.current = abort;
			setStartedByHold(isHold);
			setPhase("starting");

			const isStale = () =>
				!mountedRef.current ||
				opSeqRef.current !== opId ||
				abort.signal.aborted ||
				disabledRef.current ||
				(isHold && !hotkeyDownRef.current);

			let current = payloadRef.current;
			if (!current) {
				try {
					const gen = settingGeneration("/api/settings/voice");
					const loaded = await loadSetting<VoiceSettingsPayload>("/api/settings/voice");
					void gen;
					current = loaded;
				} catch (cause) {
					if (!isStale()) {
						startAbortRef.current = null;
						setPhase("idle");
						onErrorRef.current(cause instanceof Error ? cause.message : "无法读取语音输入状态。");
					}
					return;
				}
			}
			if (isStale()) {
				if (mountedRef.current && opSeqRef.current === opId) {
					startAbortRef.current = null;
					setPhase("idle");
				}
				return;
			}

			const pkg = current.package;
			if (!pkg?.installed) {
				startAbortRef.current = null;
				setPhase("idle");
				if (pkg && (pkg.state === "checking" || pkg.state === "downloading" || pkg.state === "verifying")) {
					onNoticeRef.current("语音输入包正在准备中，请等待安装完成后使用。");
				} else {
					setMissingPackOpen(true);
				}
				return;
			}
			if (!current.settings.enabled) {
				startAbortRef.current = null;
				setPhase("idle");
				onNoticeRef.current("语音输入已在设置中关闭，可在「设置 · 语音输入」开启。");
				return;
			}

			try {
				const handle = await startBrowserVoiceCapture({
					deviceId: effectiveWebMicrophoneId(current.settings),
					recordAudio: true,
					signal: abort.signal,
					onMeter: (_level, nextBars) => {
						if (!mountedRef.current || opSeqRef.current !== opId) return;
						const now = performance.now();
						if (now - lastMeterAtRef.current >= 55) {
							lastMeterAtRef.current = now;
							setBars(nextBars);
						}
					},
					onMaxDuration: () => {
						if (!mountedRef.current || opSeqRef.current !== opId) return;
						onNoticeRef.current("已达到单次 3 分钟录音上限，正在自动转写。");
						void stopAndTranscribe(opId);
					},
					onDeviceEnded: (msg) => {
						if (!mountedRef.current || opSeqRef.current !== opId) return;
						cancelRecording();
						onErrorRef.current(msg);
					},
				});

				// Crucial guard: if key was released, draft changed, or component unmounted while
				// waiting for getUserMedia/AudioContext, immediately cancel the mic handle and stop.
				if (isStale()) {
					handle.cancel();
					if (mountedRef.current && opSeqRef.current === opId) {
						startAbortRef.current = null;
						setPhase("idle");
					}
					return;
				}

				startAbortRef.current = null;
				captureRef.current = handle;
				startedAtRef.current = Date.now();
				setElapsedSecs(0);
				setBars(DEFAULT_BARS);
				setPhase("recording");
				clearTimer();
				timerRef.current = window.setInterval(() => {
					if (!mountedRef.current || opSeqRef.current !== opId) {
						clearTimer();
						return;
					}
					setElapsedSecs(Math.floor((Date.now() - startedAtRef.current) / 1000));
				}, 250);
			} catch (cause) {
				if (mountedRef.current && opSeqRef.current === opId) {
					startAbortRef.current = null;
					setPhase("idle");
					if (!abort.signal.aborted) {
						onErrorRef.current(cause instanceof Error ? cause.message : "无法打开麦克风。");
					}
				}
			}
		},
		[clearTimer, stopAndTranscribe, cancelRecording],
	);

	const toggleButton = useCallback(() => {
		if (phaseRef.current === "recording") {
			void stopAndTranscribe();
			return;
		}
		if (phaseRef.current === "starting") {
			cancelRecording();
			return;
		}
		if (disabled || phaseRef.current === "transcribing") return;
		void beginRecording(false);
	}, [disabled, stopAndTranscribe, beginRecording, cancelRecording]);

	const retryTranscribe = useCallback(() => {
		const audio = failedAudioRef.current;
		if (!audio || phaseRef.current !== "failed_retry") return;
		const opId = ++opSeqRef.current;
		void submitAudio(audio, opId);
	}, [submitAudio]);

	const dismissRetry = useCallback(() => {
		failedAudioRef.current = null;
		setFailedMessage("");
		if (phaseRef.current === "failed_retry") setPhase("idle");
	}, []);

	// Focused window voice hotkey (default Right Alt), active only when composer is mounted and not inert/occluded.
	useEffect(() => {
		const isBlocked = () => {
			if (disabledRef.current || !document.hasFocus()) return true;
			if (hasActiveBlockingModal(document) || hasActiveBlockingPopover(document)) return true;
			if (document.querySelector(".palette-scrim, .standby-scrim, .mobile-sidebar-scrim")) return true;
			const active = document.activeElement;
			if (active?.closest("[inert]")) return true;
			const composer = document.querySelector(".composer-shell");
			if (!composer || composer.closest("[inert]")) return true;
			return false;
		};

		const onKeyDown = (event: KeyboardEvent) => {
			if (event.isComposing || event.keyCode === 229) return;
			if (event.key === "Escape" && (phaseRef.current === "recording" || phaseRef.current === "starting")) {
				if (hasActiveBlockingPopover(document) || hasActiveBlockingModal(document)) return;
				event.preventDefault();
				event.stopPropagation();
				cancelRecording();
				return;
			}
			const settings = payloadRef.current?.settings;
			if (!settings?.enabled) return;
			const spec = settings.hotkey || "RAlt";
			if (!matchesVoiceHotkeyDown(spec, event)) return;
			if (isBlocked()) return;

			event.preventDefault();
			if (event.repeat || hotkeyDownRef.current) return;
			hotkeyDownRef.current = true;
			pressedCodeRef.current = event.code;

			if (settings.triggerMode === "hold") {
				void beginRecording(true);
			} else if (phaseRef.current === "recording") {
				void stopAndTranscribe();
			} else if (phaseRef.current === "starting") {
				cancelRecording();
			} else {
				void beginRecording(false);
			}
		};

		const onKeyUp = (event: KeyboardEvent) => {
			if (!hotkeyDownRef.current) return;
			const spec = payloadRef.current?.settings?.hotkey || "RAlt";
			if (!matchesVoiceHotkeyUp(spec, event, pressedCodeRef.current)) return;
			hotkeyDownRef.current = false;
			pressedCodeRef.current = null;
			if (startedByHoldRef.current) {
				if (phaseRef.current === "starting") {
					cancelRecording();
				} else if (phaseRef.current === "recording") {
					void stopAndTranscribe();
				}
			}
		};

		const onBlur = () => {
			if (!hotkeyDownRef.current && phaseRef.current !== "starting") return;
			hotkeyDownRef.current = false;
			pressedCodeRef.current = null;
			if (startedByHoldRef.current) {
				if (phaseRef.current === "starting") {
					cancelRecording();
				} else if (phaseRef.current === "recording") {
					void stopAndTranscribe();
				}
			}
		};

		window.addEventListener("keydown", onKeyDown, true);
		window.addEventListener("keyup", onKeyUp, true);
		window.addEventListener("blur", onBlur);
		return () => {
			window.removeEventListener("keydown", onKeyDown, true);
			window.removeEventListener("keyup", onKeyUp, true);
			window.removeEventListener("blur", onBlur);
		};
	}, [beginRecording, stopAndTranscribe, cancelRecording]);

	const hotkeyLabel = formatVoiceHotkeyLabel(voiceResource.data?.settings?.hotkey ?? "RAlt");

	return {
		phase,
		bars,
		elapsedSecs,
		startedByHold,
		failedMessage,
		hotkeyLabel,
		missingPackOpen,
		setMissingPackOpen,
		toggleButton,
		cancelRecording,
		retryTranscribe,
		dismissRetry,
	};
}
