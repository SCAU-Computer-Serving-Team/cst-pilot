import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { cachedSetting, invalidateSetting, loadSetting, updateVoicePackage } from "../data/settings-resource-cache";
import { useGlobalEvents } from "../data/web-state";
import { useSettingsResource } from "../settings/use-settings-resource";
import { hasActiveBlockingModal, hasActiveBlockingPopover } from "../shell/input-shortcuts";
import { hasOpenDismissiblePanel } from "../shell/panel-dismiss";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import {
	type BrowserVoiceCaptureHandle,
	cancelVoiceStream,
	effectiveWebMicrophoneId,
	finishVoiceStream,
	polishVoiceText,
	pushVoiceStreamChunk,
	recordVoicePolishEvent,
	startBrowserVoiceCapture,
	startVoiceStream,
	transcribeVoicePcm16,
	type VoiceSettingsPayload,
} from "./voice-audio";
import {
	IDLE_VOICE_STATE,
	type PendingPolishSpan,
	shouldBypassPolish,
	transitionVoiceFsm,
	VOICE_POLISH_HARD_TIMEOUT_MS,
	type VoiceFsmEffect,
	type VoiceFsmEvent,
	type VoiceFsmState,
	type VoicePolishReason,
	type VoiceUiPhase,
	voiceUiPhase,
} from "./voice-fsm";
import { formatVoiceHotkeyLabel, matchesVoiceHotkeyDown, matchesVoiceHotkeyUp } from "./voice-hotkey";

export type { VoiceUiPhase };

const VOICE_WAVE_BAR_COUNT = 24;
const EMPTY_BARS: readonly number[] = Array.from({ length: VOICE_WAVE_BAR_COUNT }, () => 0);
const REDUCED_MOTION_BARS: readonly number[] = [
	0.05, 0.05, 0.08, 0.25, 0.55, 0.82, 0.45, 0.2, 0.52, 0.9, 0.55, 0.22, 0.08, 0.05, 0.05, 0.2, 0.58, 0.88, 0.52, 0.25,
	0.65, 0.8, 0.42, 0.22,
];

function prefersReducedMotion(): boolean {
	return typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

function parsePolishReason(raw: string | null | undefined): VoicePolishReason {
	switch (raw) {
		case "edited_inside":
		case "sent":
		case "draft_switched":
		case "timeout_4s":
		case "no_provider":
		case "guard_rejected":
		case "provider_error":
		case "short_bypass":
		case "final_verify_mismatch":
		case "disabled":
			return raw;
		case "auth_error":
		case "rate_limited":
			return "provider_error";
		case "empty_output":
		case "answer_bloat":
			return "guard_rejected";
		case "settings_unavailable":
			return "disabled";
		default:
			return "network_error";
	}
}

export type VoiceEditorBridge = {
	readSnapshot: () => { text: string; selStart: number; selEnd: number; imeComposing: boolean };
	getContextPrefix: (anchorOffset: number) => string | undefined;
	onStreamUpdate: (text: string) => void;
	onStreamRevert: () => void;
	onCommitFinalText: (text: string, fadeSettle: boolean) => void;
	onCommitPendingSpan: (text: string, span: PendingPolishSpan) => void;
	onUpdatePendingSpan: (span: PendingPolishSpan) => void;
	onReplacePendingSpan: (
		start: number,
		end: number,
		text: string,
		nextSelStart: number,
		nextSelEnd: number,
		fadeSettle: boolean,
	) => void;
	onSettlePendingSpan: (fadeSettle: boolean) => void;
};

export function useVoiceInput({
	disabled,
	draftKey,
	editor,
	onNotice,
	onError,
}: {
	disabled: boolean;
	draftKey: string;
	editor: VoiceEditorBridge;
	onNotice: (message: string) => void;
	onError: (message: string) => void;
}) {
	const appActive = useWorkspaceShell()?.appActive ?? false;
	const voiceResource = useSettingsResource<VoiceSettingsPayload>("/api/settings/voice");
	const [phase, renderPhase] = useState<VoiceUiPhase>("idle");
	const [bars, setBars] = useState<readonly number[]>(EMPTY_BARS);
	const [elapsedSecs, setElapsedSecs] = useState(0);
	const [missingPackOpen, setMissingPackOpen] = useState(false);

	const mountedRef = useRef(true);
	const disabledRef = useRef(disabled);
	const draftKeyRef = useRef(draftKey);
	const fsmRef = useRef<VoiceFsmState>(IDLE_VOICE_STATE);
	const phaseRef = useRef<VoiceUiPhase>("idle");
	const syncPhaseFromFsm = useCallback(() => {
		const next = voiceUiPhase(fsmRef.current);
		if (phaseRef.current !== next) {
			phaseRef.current = next;
			if (mountedRef.current) renderPhase(next);
		}
	}, []);

	const captureRef = useRef<BrowserVoiceCaptureHandle | null>(null);
	const timerRef = useRef<number | null>(null);
	const startedAtRef = useRef(0);
	const hotkeyDownRef = useRef(false);
	const pressedCodeRef = useRef<string | null>(null);
	const pressedSpecRef = useRef("");
	const lastMeterAtRef = useRef(0);
	const opSeqRef = useRef(0);
	const startAbortRef = useRef<AbortController | null>(null);
	const transcribeAbortRef = useRef<AbortController | null>(null);
	const polishAbortRef = useRef<AbortController | null>(null);
	const polishTimeoutRef = useRef<number | null>(null);
	const polishStartedAtRef = useRef<number | null>(null);
	const polishRawCharsRef = useRef<number>(0);
	const pendingSegmentsRef = useRef<string[]>([]);
	const pendingLocalCommitRef = useRef<
		| { kind: "localFinished"; opId: number; rawText: string; speculativePolished: string | null }
		| { kind: "stopCutoff"; opId: number; liveText: string }
		| null
	>(null);
	const streamIdRef = useRef<string | null>(null);
	const streamStopRef = useRef(false);
	const streamLoopPromiseRef = useRef<Promise<string | null> | null>(null);
	const streamAbortRef = useRef<AbortController | null>(null);

	const editorRef = useRef(editor);
	const onNoticeRef = useRef(onNotice);
	const onErrorRef = useRef(onError);
	const payloadRef = useRef(voiceResource.data);
	useLayoutEffect(() => {
		disabledRef.current = disabled || appActive;
		draftKeyRef.current = draftKey;
		editorRef.current = editor;
		onNoticeRef.current = onNotice;
		onErrorRef.current = onError;
		payloadRef.current = voiceResource.data;
	}, [disabled, appActive, draftKey, editor, onNotice, onError, voiceResource.data]);

	useLayoutEffect(() => {
		mountedRef.current = true;
		return () => {
			mountedRef.current = false;
		};
	}, []);

	const refreshVoiceSettings = useCallback(() => {
		invalidateSetting("/api/settings/voice");
		void loadSetting<VoiceSettingsPayload>("/api/settings/voice").catch(() => {});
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
				updateVoicePackage(parsed.package);
			} else if (
				(parsed?.type === "settings_changed" && parsed.scope === "voice") ||
				parsed?.type === "models_changed" ||
				parsed?.type === "auth_changed"
			) {
				refreshVoiceSettings();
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

	const clearPolishHandles = useCallback(() => {
		if (polishTimeoutRef.current !== null) {
			window.clearTimeout(polishTimeoutRef.current);
			polishTimeoutRef.current = null;
		}
		polishAbortRef.current?.abort();
		polishAbortRef.current = null;
	}, []);

	const abortActiveStream = useCallback((overrideStreamId?: string | null) => {
		streamAbortRef.current?.abort();
		streamAbortRef.current = null;
		streamStopRef.current = true;
		streamLoopPromiseRef.current = null;
		const sid = overrideStreamId ?? streamIdRef.current;
		streamIdRef.current = null;
		if (sid) cancelVoiceStream(sid);
	}, []);

	const dispatchRef = useRef<(event: VoiceFsmEvent) => void>(() => {});

	const startCloudPolish = useCallback(
		(
			opId: number,
			activeDraftKey: string,
			rawText: string,
			streamId: string | null,
			startedAt: number,
			contextPrefix?: string,
		) => {
			clearPolishHandles();
			const abort = new AbortController();
			polishAbortRef.current = abort;
			const segments = pendingSegmentsRef.current;
			pendingSegmentsRef.current = [];

			polishStartedAtRef.current = startedAt;
			polishRawCharsRef.current = Array.from(rawText).length;

			// Include local prefix extraction and editor updates in the same budget.
			polishTimeoutRef.current = window.setTimeout(
				() => {
					polishTimeoutRef.current = null;
					dispatchRef.current({ type: "polishTimeout4s", opId });
				},
				Math.max(0, Math.ceil(startedAt + VOICE_POLISH_HARD_TIMEOUT_MS - performance.now())),
			);

			void polishVoiceText(
				{
					rawText,
					...(segments.length ? { segments } : {}),
					...(streamId ? { streamId } : {}),
					...(contextPrefix ? { contextPrefix } : {}),
					opId,
				},
				abort.signal,
				startedAt,
			)
				.then((resp) => {
					if (abort.signal.aborted || !mountedRef.current) return;
					// Cancel the 4s local deadline once the cloud response has arrived so an
					// IME-deferred result is never killed while the user finishes selecting text.
					if (polishTimeoutRef.current !== null) {
						window.clearTimeout(polishTimeoutRef.current);
						polishTimeoutRef.current = null;
					}
					const snap = editorRef.current.readSnapshot();
					dispatchRef.current({
						type: "polishResponse",
						opId,
						draftKey: activeDraftKey,
						polishedText: resp.polished && resp.text.trim() ? resp.text : null,
						fallbackReason: resp.polished ? null : parsePolishReason(resp.fallbackReason),
						editorText: snap.text,
						selStart: snap.selStart,
						selEnd: snap.selEnd,
						imeComposing: snap.imeComposing,
					});
				})
				.catch((cause: unknown) => {
					if (abort.signal.aborted || !mountedRef.current) return;
					const isTimeout =
						cause instanceof DOMException && (cause.name === "TimeoutError" || cause.name === "AbortError");
					const snap = editorRef.current.readSnapshot();
					dispatchRef.current({
						type: "polishResponse",
						opId,
						draftKey: activeDraftKey,
						polishedText: null,
						fallbackReason: isTimeout ? "timeout_4s" : "network_error",
						editorText: snap.text,
						selStart: snap.selStart,
						selEnd: snap.selEnd,
						imeComposing: snap.imeComposing,
					});
				});
		},
		[clearPolishHandles],
	);

	const executeEffects = useCallback(
		(effects: readonly VoiceFsmEffect[], polishDurationMs: number, polishRawChars: number) => {
			for (const effect of effects) {
				switch (effect.type) {
					case "updateLivePreview":
						editorRef.current.onStreamUpdate(effect.text);
						break;
					case "clearLivePreview":
						editorRef.current.onStreamRevert();
						break;
					case "cancelStream":
						clearTimer();
						startAbortRef.current?.abort();
						startAbortRef.current = null;
						transcribeAbortRef.current?.abort();
						transcribeAbortRef.current = null;
						captureRef.current?.cancel();
						captureRef.current = null;
						abortActiveStream(effect.streamId);
						if (mountedRef.current) {
							setBars(EMPTY_BARS);
							setElapsedSecs(0);
						}
						break;
					case "commitFinalText":
						clearPolishHandles();
						polishStartedAtRef.current = null;
						polishRawCharsRef.current = 0;
						pendingSegmentsRef.current = [];
						editorRef.current.onCommitFinalText(effect.text, effect.fadeSettle);
						break;
					case "commitPendingSpanAndStartPolish": {
						const startedAt = performance.now();
						const prefix = editorRef.current.getContextPrefix(effect.span.start);
						editorRef.current.onCommitPendingSpan(effect.text, effect.span);
						startCloudPolish(effect.opId, draftKeyRef.current, effect.text, effect.streamId, startedAt, prefix);
						break;
					}
					case "updatePendingSpan":
						editorRef.current.onUpdatePendingSpan(effect.span);
						break;
					case "replacePendingSpan":
						clearPolishHandles();
						polishStartedAtRef.current = null;
						polishRawCharsRef.current = 0;
						editorRef.current.onReplacePendingSpan(
							effect.start,
							effect.end,
							effect.text,
							effect.nextSelStart,
							effect.nextSelEnd,
							effect.fadeSettle,
						);
						break;
					case "settlePendingSpanToPrimary":
						clearPolishHandles();
						polishStartedAtRef.current = null;
						polishRawCharsRef.current = 0;
						editorRef.current.onSettlePendingSpan(effect.fadeSettle);
						break;
					case "abortPolish":
						clearPolishHandles();
						polishStartedAtRef.current = null;
						polishRawCharsRef.current = 0;
						// `settlePendingSpanToPrimary` always accompanies `abortPolish`; `timeout_4s`
						// telemetry is emitted once in `logFallback` to prevent duplicate events.
						if (effect.reason !== "timeout_4s") {
							recordVoicePolishEvent(
								"invalidated",
								effect.reason,
								effect.opId,
								polishDurationMs,
								polishRawChars,
							);
						}
						break;
					case "logFallback":
						if (
							effect.reason === "timeout_4s" ||
							effect.reason === "network_error" ||
							effect.reason === "final_verify_mismatch"
						) {
							recordVoicePolishEvent(
								effect.reason === "timeout_4s" ? "timeout" : "fallback",
								effect.reason,
								effect.opId,
								polishDurationMs,
								polishRawChars,
							);
						}
						break;
				}
			}
		},
		[abortActiveStream, clearPolishHandles, clearTimer, startCloudPolish],
	);

	const dispatch = useCallback(
		(event: VoiceFsmEvent) => {
			const polishDurationMs =
				polishStartedAtRef.current !== null
					? Math.max(0, Math.round(performance.now() - polishStartedAtRef.current))
					: 0;
			const polishRawChars = polishRawCharsRef.current;
			const [next, effects] = transitionVoiceFsm(fsmRef.current, event);
			fsmRef.current = next;
			syncPhaseFromFsm();
			executeEffects(effects, polishDurationMs, polishRawChars);
		},
		[executeEffects, syncPhaseFromFsm],
	);
	dispatchRef.current = dispatch;

	const cancelAll = useCallback(() => {
		opSeqRef.current++;
		clearTimer();
		clearPolishHandles();
		if (fsmRef.current.kind === "idle" || fsmRef.current.kind === "polishing") abortActiveStream();
		startAbortRef.current?.abort();
		startAbortRef.current = null;
		transcribeAbortRef.current?.abort();
		transcribeAbortRef.current = null;
		hotkeyDownRef.current = false;
		pressedCodeRef.current = null;
		pendingSegmentsRef.current = [];
		pendingLocalCommitRef.current = null;
		polishStartedAtRef.current = null;
		polishRawCharsRef.current = 0;
		const handle = captureRef.current;
		captureRef.current = null;
		handle?.cancel();
		if (fsmRef.current.kind !== "idle") {
			dispatch({ type: "disabledOrCleared" });
		} else {
			editorRef.current.onStreamRevert();
		}
		if (mountedRef.current) {
			setMissingPackOpen(false);
			setBars(EMPTY_BARS);
			setElapsedSecs(0);
		}
	}, [abortActiveStream, clearPolishHandles, clearTimer, dispatch]);

	const aiPolishEnabled = useCallback(() => {
		const payload = payloadRef.current ?? cachedSetting<VoiceSettingsPayload>("/api/settings/voice");
		return payload?.settings?.aiPolish ?? true;
	}, []);

	/** Stops incremental capture during `recording` (`■` button or `Esc`), preserving already-recognized text. */
	const stopCutoff = useCallback(() => {
		const cur = fsmRef.current;
		if (cur.kind !== "recording") return false;
		clearTimer();
		startAbortRef.current?.abort();
		startAbortRef.current = null;
		const handle = captureRef.current;
		captureRef.current = null;
		handle?.cancel();
		streamStopRef.current = true;
		streamAbortRef.current?.abort();
		streamAbortRef.current = null;
		streamLoopPromiseRef.current = null;
		const snap = editorRef.current.readSnapshot();
		if (snap.imeComposing && cur.liveText.trim()) {
			editorRef.current.onStreamRevert();
			pendingLocalCommitRef.current = { kind: "stopCutoff", opId: cur.opId, liveText: cur.liveText };
		} else {
			dispatch({
				type: "stopCutoff",
				opId: cur.opId,
				anchorOffset: snap.selEnd,
				canPolish: aiPolishEnabled() && !shouldBypassPolish(cur.liveText),
			});
		}
		if (mountedRef.current) {
			setBars(EMPTY_BARS);
			setElapsedSecs(0);
		}
		return true;
	}, [aiPolishEnabled, clearTimer, dispatch]);

	const notifyEditorEdited = useCallback(
		(
			prevText: string,
			nextText: string,
			prevSelStart: number,
			prevSelEnd: number,
			nextSelStart: number,
			nextSelEnd: number,
		) => {
			if (fsmRef.current.kind !== "polishing") return;
			dispatch({
				type: "editorEdited",
				prevText,
				nextText,
				prevSelStart,
				prevSelEnd,
				nextSelStart,
				nextSelEnd,
			});
		},
		[dispatch],
	);

	const notifyImeCompositionEnded = useCallback(
		(editorText: string, selStart: number, selEnd: number) => {
			const pending = pendingLocalCommitRef.current;
			if (pending) {
				pendingLocalCommitRef.current = null;
				if (pending.kind === "stopCutoff") {
					dispatch({
						type: "stopCutoff",
						opId: pending.opId,
						anchorOffset: selEnd,
						canPolish: aiPolishEnabled() && !shouldBypassPolish(pending.liveText),
					});
				} else {
					dispatch({
						type: "localFinished",
						opId: pending.opId,
						rawText: pending.rawText,
						speculativePolished: pending.speculativePolished,
						anchorOffset: selEnd,
						canPolish: aiPolishEnabled() && !shouldBypassPolish(pending.rawText),
					});
				}
				return;
			}
			if (fsmRef.current.kind !== "polishing") return;
			dispatch({ type: "imeCompositionEnded", editorText, selStart, selEnd });
		},
		[aiPolishEnabled, dispatch],
	);

	const notifySubmitted = useCallback(() => {
		if (fsmRef.current.kind === "polishing") {
			dispatch({ type: "submitted" });
		}
	}, [dispatch]);

	// Invalidate active voice state on draft switch (kept separate from unmount cleanup so
	// switching `draftKey` reaches `draftSwitched` instead of being preempted by `cancelAll`).
	const prevDraftRef = useRef(draftKey);
	const cancelAllRef = useRef(cancelAll);
	cancelAllRef.current = cancelAll;
	useLayoutEffect(() => {
		if (prevDraftRef.current !== draftKey) {
			prevDraftRef.current = draftKey;
			if (fsmRef.current.kind === "polishing") {
				dispatch({ type: "draftSwitched", nextDraftKey: draftKey });
			} else if (fsmRef.current.kind !== "idle") {
				cancelAllRef.current();
			}
		}
	}, [draftKey, dispatch]);

	useEffect(() => () => cancelAllRef.current(), []);

	const voiceUnavailable = voiceResource.data?.settings.enabled === false || Boolean(voiceResource.data?.configError);
	useLayoutEffect(() => {
		if (appActive || voiceUnavailable || disabled) cancelAll();
	}, [disabled, appActive, voiceUnavailable, cancelAll]);

	const polishModelKey = JSON.stringify(voiceResource.data?.settings.polishModel ?? "auto");
	const previousModel = useRef(polishModelKey);
	const polishDisabled = voiceResource.data?.settings.aiPolish === false;
	useLayoutEffect(() => {
		if (fsmRef.current.kind === "polishing" && (polishDisabled || previousModel.current !== polishModelKey)) {
			dispatch({ type: "disabledOrCleared" });
		}
		previousModel.current = polishModelKey;
	}, [polishDisabled, polishModelKey, dispatch]);

	const stopAndTranscribe = useCallback(
		async (expectedOpId?: number) => {
			const cur = fsmRef.current;
			if (cur.kind !== "recording") return;
			const opId = expectedOpId ?? cur.opId;
			if (cur.opId !== opId) return;
			const handle = captureRef.current;
			if (!handle) {
				cancelAll();
				return;
			}
			clearTimer();
			captureRef.current = null;
			streamStopRef.current = true;
			const loop = streamLoopPromiseRef.current;
			streamLoopPromiseRef.current = null;
			dispatch({ type: "stopNormal", opId });
			const abort = new AbortController();
			transcribeAbortRef.current = abort;
			try {
				const audio = await handle.stop();
				if (fsmRef.current.kind !== "flushingLocal" || fsmRef.current.opId !== opId) return;
				if (audio.durationMs < 250) {
					dispatch({ type: "captureFailed", opId });
					return;
				}
				const sid = await loop;
				if (fsmRef.current.kind !== "flushingLocal" || fsmRef.current.opId !== opId) return;
				if (!sid && !audio.pcm16Bytes.length) {
					dispatch({ type: "captureFailed", opId });
					return;
				}
				const result = sid
					? await finishVoiceStream(sid, handle.takeLivePcm16(), audio.sampleRate, abort.signal)
					: await transcribeVoicePcm16(audio.pcm16Bytes, audio.sampleRate, abort.signal);
				if (fsmRef.current.kind !== "flushingLocal" || fsmRef.current.opId !== opId) return;
				transcribeAbortRef.current = null;
				streamAbortRef.current = null;
				streamIdRef.current = null;
				pendingSegmentsRef.current = result.segments ?? [];
				const snap = editorRef.current.readSnapshot();
				const clean = result.speechDetected ? result.text.trim() : "";
				const spec = result.speculativePolished?.trim() || null;
				if (snap.imeComposing && clean) {
					editorRef.current.onStreamRevert();
					pendingLocalCommitRef.current = {
						kind: "localFinished",
						opId,
						rawText: clean,
						speculativePolished: spec,
					};
				} else {
					dispatch({
						type: "localFinished",
						opId,
						rawText: clean,
						speculativePolished: spec,
						anchorOffset: snap.selEnd,
						canPolish: aiPolishEnabled() && !shouldBypassPolish(clean),
					});
				}
			} catch {
				if (fsmRef.current.kind === "flushingLocal" && fsmRef.current.opId === opId) {
					dispatch({ type: "captureFailed", opId });
				}
			}
		},
		[aiPolishEnabled, cancelAll, clearTimer, dispatch],
	);

	const beginRecording = useCallback(
		async (isHold: boolean) => {
			if (disabledRef.current || fsmRef.current.kind !== "idle" || editorRef.current.readSnapshot().imeComposing) {
				return;
			}

			const checkPayloadGuard = (current: VoiceSettingsPayload): boolean => {
				if (current.configError) {
					onErrorRef.current(current.configError);
					return false;
				}
				const pkg = current.package;
				if (!pkg?.installed) {
					if (pkg && (pkg.state === "checking" || pkg.state === "downloading" || pkg.state === "verifying")) {
						onNoticeRef.current("语音输入包正在准备中，请等待安装完成后使用。");
					} else {
						setMissingPackOpen(true);
					}
					return false;
				}
				if (!current.settings.enabled) {
					onNoticeRef.current("语音输入已在设置中关闭，可在「设置 · 语音输入」开启。");
					return false;
				}
				return true;
			};

			let current = cachedSetting<VoiceSettingsPayload>("/api/settings/voice");
			if (current && !checkPayloadGuard(current)) {
				return;
			}

			const opId = ++opSeqRef.current;
			const abort = new AbortController();
			startAbortRef.current = abort;
			startedAtRef.current = Date.now();
			setElapsedSecs(0);
			setBars(prefersReducedMotion() ? REDUCED_MOTION_BARS : EMPTY_BARS);
			dispatch({
				type: "startRecording",
				opId,
				draftKey: draftKeyRef.current,
				startedByHold: isHold,
			});

			clearTimer();
			timerRef.current = window.setInterval(() => {
				if (!mountedRef.current || fsmRef.current.kind !== "recording" || fsmRef.current.opId !== opId) return;
				if (document.hidden || !document.hasFocus()) return;
				setElapsedSecs(Math.floor((Date.now() - startedAtRef.current) / 1000));
			}, 250);

			const isStale = () =>
				!mountedRef.current ||
				fsmRef.current.kind !== "recording" ||
				fsmRef.current.opId !== opId ||
				abort.signal.aborted ||
				document.hidden ||
				!document.hasFocus() ||
				disabledRef.current ||
				(isHold && !hotkeyDownRef.current);

			const revertSilently = () => {
				if (fsmRef.current.kind !== "recording" || fsmRef.current.opId !== opId) return;
				dispatch({ type: "captureFailed", opId });
			};

			if (!current) {
				try {
					current = await loadSetting<VoiceSettingsPayload>("/api/settings/voice");
				} catch {
					revertSilently();
					return;
				}
				if (isStale()) {
					revertSilently();
					return;
				}
				if (!checkPayloadGuard(current)) {
					revertSilently();
					return;
				}
			}

			try {
				const handle = await startBrowserVoiceCapture({
					deviceId: effectiveWebMicrophoneId(current.settings),
					recordAudio: true,
					signal: abort.signal,
					onMeter: (level) => {
						if (!mountedRef.current || fsmRef.current.kind !== "recording" || fsmRef.current.opId !== opId)
							return;
						if (document.hidden || !document.hasFocus() || prefersReducedMotion()) return;
						const now = performance.now();
						if (now - lastMeterAtRef.current >= 60) {
							lastMeterAtRef.current = now;
							setBars((prev) => [...prev.slice(1), level]);
						}
					},
					onMaxDuration: () => {
						if (!mountedRef.current || fsmRef.current.kind !== "recording" || fsmRef.current.opId !== opId)
							return;
						onNoticeRef.current("已达到单次 10 分钟录音上限，已自动停止录音。");
						void stopAndTranscribe(opId);
					},
					onSilenceTimeout: () => {
						if (!mountedRef.current || fsmRef.current.kind !== "recording" || fsmRef.current.opId !== opId)
							return;
						onNoticeRef.current("连续 1 分钟未检测到语音输入，已自动停止录音。");
						void stopAndTranscribe(opId);
					},
					onDeviceEnded: () => {
						if (!mountedRef.current || fsmRef.current.kind !== "recording" || fsmRef.current.opId !== opId)
							return;
						dispatch({ type: "captureFailed", opId });
					},
				});

				if (isStale()) {
					handle.cancel();
					revertSilently();
					return;
				}

				startAbortRef.current = null;
				captureRef.current = handle;
				startedAtRef.current = Date.now();
				streamStopRef.current = false;
				streamIdRef.current = null;
				const streamAbort = new AbortController();
				streamAbortRef.current = streamAbort;
				streamLoopPromiseRef.current = (async (): Promise<string | null> => {
					const started = await startVoiceStream();
					const sid = started.streamId;
					if (
						fsmRef.current.kind !== "recording" ||
						fsmRef.current.opId !== opId ||
						streamAbort.signal.aborted ||
						!started.streaming
					) {
						if (sid) cancelVoiceStream(sid);
						return null;
					}
					if (!sid) throw new Error("缺少语音会话标识");
					handle.markStreamingActive();
					streamIdRef.current = sid;
					dispatch({ type: "streamReady", opId, streamId: sid });
					while (!streamStopRef.current && !streamAbort.signal.aborted) {
						await new Promise<void>((resolve) => window.setTimeout(resolve, 180));
						if (streamStopRef.current || streamAbort.signal.aborted) break;
						const chunk = handle.takeLivePcm16(3200);
						if (!chunk.length) continue;
						const res = await pushVoiceStreamChunk(sid, chunk, 16_000, streamAbort.signal);
						if (streamStopRef.current || streamAbort.signal.aborted) break;
						dispatch({ type: "partialTranscript", opId, text: res.text });
					}
					return sid;
				})().catch(() => {
					const active = fsmRef.current;
					if ((active.kind === "recording" || active.kind === "flushingLocal") && active.opId === opId) {
						dispatch({ type: "captureFailed", opId });
					}
					return null;
				});
			} catch {
				revertSilently();
			}
		},
		[clearTimer, dispatch, stopAndTranscribe],
	);

	const toggleButton = useCallback(() => {
		if (fsmRef.current.kind === "recording") {
			void stopAndTranscribe();
			return;
		}
		if (fsmRef.current.kind === "flushingLocal" || fsmRef.current.kind === "polishing") {
			// Non-interruptible during local flush and cloud text polish.
			return;
		}
		if (disabled) return;
		void beginRecording(false);
	}, [disabled, stopAndTranscribe, beginRecording]);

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
			if (
				active instanceof HTMLElement &&
				!composer.contains(active) &&
				(active.tagName === "INPUT" ||
					active.tagName === "TEXTAREA" ||
					active.tagName === "SELECT" ||
					active.isContentEditable)
			) {
				return true;
			}
			return false;
		};

		const onKeyDown = (event: KeyboardEvent) => {
			if (event.isComposing || event.keyCode === 229) return;
			if (event.key === "Escape" && fsmRef.current.kind === "recording") {
				if (
					event.defaultPrevented ||
					hasOpenDismissiblePanel() ||
					hasActiveBlockingPopover(document) ||
					hasActiveBlockingModal(document)
				)
					return;
				event.preventDefault();
				event.stopPropagation();
				stopCutoff();
				return;
			}
			const settings = (payloadRef.current ?? cachedSetting<VoiceSettingsPayload>("/api/settings/voice"))?.settings;
			if (settings && !settings.enabled) return;
			const spec = settings?.hotkey || "RAlt";
			if (!matchesVoiceHotkeyDown(spec, event)) return;
			if (isBlocked()) return;

			event.preventDefault();
			if (event.repeat || hotkeyDownRef.current) return;
			hotkeyDownRef.current = true;
			pressedCodeRef.current = event.code;
			pressedSpecRef.current = spec;

			if (settings?.triggerMode === "hold") {
				if (fsmRef.current.kind === "recording" && !fsmRef.current.startedByHold) {
					void stopAndTranscribe();
				} else if (fsmRef.current.kind === "idle") {
					void beginRecording(true);
				}
			} else if (fsmRef.current.kind === "recording") {
				void stopAndTranscribe();
			} else if (fsmRef.current.kind === "idle") {
				void beginRecording(false);
			}
		};

		const onKeyUp = (event: KeyboardEvent) => {
			if (!hotkeyDownRef.current) return;
			const spec = pressedSpecRef.current;
			if (!matchesVoiceHotkeyUp(spec, event, pressedCodeRef.current)) return;
			hotkeyDownRef.current = false;
			pressedCodeRef.current = null;
			if (fsmRef.current.kind === "recording" && fsmRef.current.startedByHold) {
				void stopAndTranscribe();
			}
		};

		const onBlur = () => {
			if (!hotkeyDownRef.current) return;
			hotkeyDownRef.current = false;
			pressedCodeRef.current = null;
			if (fsmRef.current.kind === "recording" && fsmRef.current.startedByHold) {
				void stopAndTranscribe();
			}
		};

		window.addEventListener("keydown", onKeyDown, true);
		window.addEventListener("keyup", onKeyUp, true);
		window.addEventListener("blur", onBlur);
		window.addEventListener("pagehide", cancelAll);
		return () => {
			window.removeEventListener("keydown", onKeyDown, true);
			window.removeEventListener("keyup", onKeyUp, true);
			window.removeEventListener("blur", onBlur);
			window.removeEventListener("pagehide", cancelAll);
		};
	}, [beginRecording, stopAndTranscribe, stopCutoff, cancelAll]);

	const hotkeyLabel = formatVoiceHotkeyLabel(voiceResource.data?.settings?.hotkey ?? "RAlt");

	return {
		phase,
		bars,
		elapsedSecs,
		hotkeyLabel,
		missingPackOpen,
		setMissingPackOpen,
		toggleButton,
		stopCutoff,
		cancelAll,
		notifyEditorEdited,
		notifyImeCompositionEnded,
		notifySubmitted,
	};
}
