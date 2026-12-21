// Pure explicit finite state machine and `PendingPolishSpan` offset tracker for two-layer
// voice input (`Idle` / `Recording` / `FlushingLocal` / `Polishing`).
// Exact TypeScript mirror of `crates/cst-client/src/voice_fsm.rs`.

/** Local wall-clock hard deadline for cloud AI text polishing (4 seconds from entering Polishing). */
export const VOICE_POLISH_HARD_TIMEOUT_MS = 4_000;

export const VOICE_SHORT_BYPASS_MAX_CHARS = 5;

const VOICE_FILLER_OR_CORRECTION_CUES = [
	"嗯",
	"啊",
	"呃",
	"额",
	"那个",
	"就是说",
	"不对",
	"改成",
	"说错了",
	"算了",
] as const;

/** Mirrors `cst_client::voice_fsm::should_bypass_polish` and server `polish::should_bypass_polish`. */
export function shouldBypassPolish(rawText: string): boolean {
	const trimmed = rawText.trim();
	if (!trimmed) return true;
	if (trimmed.startsWith("/") && !/\s/u.test(trimmed)) return true;
	const chars = Array.from(trimmed);
	if (chars.length > VOICE_SHORT_BYPASS_MAX_CHARS) return false;
	if (!/^[\u4E00-\u9FFF，。？！、；：]+$/u.test(trimmed)) return false;
	if (VOICE_FILLER_OR_CORRECTION_CUES.some((cue) => trimmed.includes(cue))) return false;
	return true;
}

export type VoicePolishReason =
	| "edited_inside"
	| "sent"
	| "draft_switched"
	| "timeout_4s"
	| "no_provider"
	| "guard_rejected"
	| "provider_error"
	| "short_bypass"
	| "network_error"
	| "final_verify_mismatch"
	| "disabled";

export type PendingPolishSpan = {
	readonly start: number;
	readonly end: number;
	readonly expectedText: string;
};

export function createPendingPolishSpan(start: number, expectedText: string): PendingPolishSpan | null {
	if (!expectedText || start < 0 || !Number.isInteger(start)) return null;
	return {
		start,
		end: start + expectedText.length,
		expectedText,
	};
}

export function spanMatchesEditor(span: PendingPolishSpan, editorText: string): boolean {
	return editorText.slice(span.start, span.end) === span.expectedText;
}

export type SpanEditOutcome = { kind: "unchanged"; span: PendingPolishSpan } | { kind: "invalidated" };

export function trackSpanEdit(
	span: PendingPolishSpan,
	prevText: string,
	nextText: string,
	prevSelStart: number,
	prevSelEnd: number,
	nextSelStart: number,
	nextSelEnd: number,
): SpanEditOutcome {
	if (prevText === nextText) {
		return spanMatchesEditor(span, nextText) ? { kind: "unchanged", span } : { kind: "invalidated" };
	}

	const prevLen = prevText.length;
	if (span.end > prevLen || !spanMatchesEditor(span, prevText)) {
		return { kind: "invalidated" };
	}

	const prevBefore = prevText.slice(0, span.start);
	const prevAfter = prevText.slice(span.end);
	const nextLen = nextText.length;
	const delta = nextLen - prevLen;
	const spanLen = span.end - span.start;

	// 1. Strictly before span.
	if (prevSelEnd <= span.start) {
		const nextStart = span.start + delta;
		const nextEnd = nextStart + spanLen;
		if (
			nextStart >= 0 &&
			nextSelEnd <= nextStart &&
			nextEnd <= nextLen &&
			nextText.slice(nextStart, nextEnd) === span.expectedText &&
			nextText.slice(nextEnd) === prevAfter
		) {
			return {
				kind: "unchanged",
				span: {
					start: nextStart,
					end: nextEnd,
					expectedText: span.expectedText,
				},
			};
		}
	}

	// 2. Strictly after span.
	if (
		prevSelStart >= span.end &&
		nextSelStart >= span.end &&
		span.end <= nextLen &&
		nextText.slice(0, span.start) === prevBefore &&
		nextText.slice(span.start, span.end) === span.expectedText
	) {
		return { kind: "unchanged", span };
	}

	return { kind: "invalidated" };
}

export function computeReplacementSelection(
	span: PendingPolishSpan,
	replacement: string,
	selStart: number,
	selEnd: number,
): [number, number] {
	const oldLen = span.end - span.start;
	const newLen = replacement.length;
	const delta = newLen - oldLen;
	const mapPos = (pos: number): number => {
		if (pos <= span.start) return pos;
		if (pos >= span.end) return Math.max(0, pos + delta);
		return span.start + newLen;
	};
	const nextStart = mapPos(selStart);
	const nextEnd = Math.max(nextStart, mapPos(selEnd));
	return [nextStart, nextEnd];
}

export type VoiceUiPhase = "idle" | "recording" | "flushing" | "polishing";

export type VoiceFsmState =
	| { readonly kind: "idle" }
	| {
			readonly kind: "recording";
			readonly opId: number;
			readonly draftKey: string;
			readonly startedByHold: boolean;
			readonly liveText: string;
			readonly streamId: string | null;
	  }
	| {
			readonly kind: "flushingLocal";
			readonly opId: number;
			readonly draftKey: string;
			readonly liveText: string;
			readonly streamId: string | null;
	  }
	| {
			readonly kind: "polishing";
			readonly opId: number;
			readonly draftKey: string;
			readonly span: PendingPolishSpan;
			readonly deferredResult: string | null;
	  };

export const IDLE_VOICE_STATE: VoiceFsmState = { kind: "idle" };

export function voiceUiPhase(state: VoiceFsmState): VoiceUiPhase {
	switch (state.kind) {
		case "idle":
			return "idle";
		case "recording":
			return "recording";
		case "flushingLocal":
			return "flushing";
		case "polishing":
			return "polishing";
		default: {
			const _exhaustive: never = state;
			return _exhaustive;
		}
	}
}

export type VoiceFsmEvent =
	| {
			readonly type: "startRecording";
			readonly opId: number;
			readonly draftKey: string;
			readonly startedByHold: boolean;
	  }
	| { readonly type: "streamReady"; readonly opId: number; readonly streamId: string }
	| { readonly type: "partialTranscript"; readonly opId: number; readonly text: string }
	| { readonly type: "stopNormal"; readonly opId: number }
	| { readonly type: "stopCutoff"; readonly opId: number; readonly anchorOffset: number; readonly canPolish: boolean }
	| { readonly type: "captureFailed"; readonly opId: number }
	| {
			readonly type: "localFinished";
			readonly opId: number;
			readonly rawText: string;
			readonly speculativePolished: string | null;
			readonly anchorOffset: number;
			readonly canPolish: boolean;
	  }
	| { readonly type: "escapePressed" }
	| { readonly type: "micButtonPressed" }
	| {
			readonly type: "editorEdited";
			readonly prevText: string;
			readonly nextText: string;
			readonly prevSelStart: number;
			readonly prevSelEnd: number;
			readonly nextSelStart: number;
			readonly nextSelEnd: number;
	  }
	| {
			readonly type: "polishResponse";
			readonly opId: number;
			readonly draftKey: string;
			readonly polishedText: string | null;
			readonly fallbackReason: VoicePolishReason | null;
			readonly editorText: string;
			readonly selStart: number;
			readonly selEnd: number;
			readonly imeComposing: boolean;
	  }
	| {
			readonly type: "imeCompositionEnded";
			readonly editorText: string;
			readonly selStart: number;
			readonly selEnd: number;
	  }
	| { readonly type: "polishTimeout4s"; readonly opId: number }
	| { readonly type: "submitted" }
	| { readonly type: "draftSwitched"; readonly nextDraftKey: string }
	| { readonly type: "disabledOrCleared" };

export type VoiceFsmEffect =
	| { readonly type: "updateLivePreview"; readonly text: string }
	| { readonly type: "clearLivePreview" }
	| { readonly type: "cancelStream"; readonly streamId: string | null }
	| { readonly type: "commitFinalText"; readonly text: string; readonly fadeSettle: boolean }
	| {
			readonly type: "commitPendingSpanAndStartPolish";
			readonly opId: number;
			readonly text: string;
			readonly span: PendingPolishSpan;
			readonly streamId: string | null;
	  }
	| { readonly type: "updatePendingSpan"; readonly span: PendingPolishSpan }
	| {
			readonly type: "replacePendingSpan";
			readonly start: number;
			readonly end: number;
			readonly text: string;
			readonly nextSelStart: number;
			readonly nextSelEnd: number;
			readonly fadeSettle: boolean;
	  }
	| { readonly type: "settlePendingSpanToPrimary"; readonly fadeSettle: boolean }
	| { readonly type: "abortPolish"; readonly opId: number; readonly reason: VoicePolishReason }
	| { readonly type: "logFallback"; readonly opId: number; readonly reason: VoicePolishReason };

function applyVerifiedPolish(
	opId: number,
	span: PendingPolishSpan,
	polished: string,
	editorText: string,
	selStart: number,
	selEnd: number,
): [VoiceFsmState, VoiceFsmEffect[]] {
	if (!spanMatchesEditor(span, editorText)) {
		return [
			IDLE_VOICE_STATE,
			[
				{ type: "settlePendingSpanToPrimary", fadeSettle: false },
				{ type: "logFallback", opId, reason: "final_verify_mismatch" },
			],
		];
	}
	const [nextSelStart, nextSelEnd] = computeReplacementSelection(span, polished, selStart, selEnd);
	return [
		IDLE_VOICE_STATE,
		[
			{
				type: "replacePendingSpan",
				start: span.start,
				end: span.end,
				text: polished,
				nextSelStart,
				nextSelEnd,
				fadeSettle: true,
			},
		],
	];
}

export function transitionVoiceFsm(state: VoiceFsmState, event: VoiceFsmEvent): [VoiceFsmState, VoiceFsmEffect[]] {
	switch (event.type) {
		case "startRecording":
			if (state.kind !== "idle") return [state, []];
			return [
				{
					kind: "recording",
					opId: event.opId,
					draftKey: event.draftKey,
					startedByHold: event.startedByHold,
					liveText: "",
					streamId: null,
				},
				[],
			];

		case "streamReady":
			if (state.kind !== "recording" || state.opId !== event.opId) return [state, []];
			return [{ ...state, streamId: event.streamId }, []];

		case "partialTranscript":
			if (state.kind !== "recording" || state.opId !== event.opId) return [state, []];
			return [
				{ ...state, liveText: event.text },
				event.text ? [{ type: "updateLivePreview", text: event.text }] : [{ type: "clearLivePreview" }],
			];

		case "stopNormal":
			if (state.kind !== "recording" || state.opId !== event.opId) return [state, []];
			return [
				{
					kind: "flushingLocal",
					opId: state.opId,
					draftKey: state.draftKey,
					liveText: state.liveText,
					streamId: state.streamId,
				},
				[],
			];

		case "stopCutoff": {
			if (state.kind !== "recording" || state.opId !== event.opId) return [state, []];
			const effects: VoiceFsmEffect[] = [{ type: "cancelStream", streamId: state.streamId }];
			const trimmed = state.liveText.trim();
			if (!trimmed) {
				effects.push({ type: "clearLivePreview" });
				return [IDLE_VOICE_STATE, effects];
			}
			if (!event.canPolish) {
				effects.push({ type: "commitFinalText", text: trimmed, fadeSettle: false });
				return [IDLE_VOICE_STATE, effects];
			}
			const span = createPendingPolishSpan(event.anchorOffset, trimmed);
			if (!span) {
				effects.push({ type: "clearLivePreview" });
				return [IDLE_VOICE_STATE, effects];
			}
			effects.push({
				type: "commitPendingSpanAndStartPolish",
				opId: state.opId,
				text: trimmed,
				span,
				streamId: state.streamId,
			});
			return [
				{
					kind: "polishing",
					opId: state.opId,
					draftKey: state.draftKey,
					span,
					deferredResult: null,
				},
				effects,
			];
		}

		case "captureFailed":
			if ((state.kind === "recording" || state.kind === "flushingLocal") && state.opId === event.opId) {
				return [
					IDLE_VOICE_STATE,
					[{ type: "cancelStream", streamId: state.streamId }, { type: "clearLivePreview" }],
				];
			}
			return [state, []];

		case "localFinished": {
			if (state.kind !== "flushingLocal" || state.opId !== event.opId) return [state, []];
			const trimmed = event.rawText.trim();
			if (!trimmed) {
				return [IDLE_VOICE_STATE, [{ type: "clearLivePreview" }]];
			}
			if (!event.canPolish) {
				return [IDLE_VOICE_STATE, [{ type: "commitFinalText", text: trimmed, fadeSettle: false }]];
			}
			const spec = event.speculativePolished?.trim() ?? "";
			if (spec) {
				return [IDLE_VOICE_STATE, [{ type: "commitFinalText", text: spec, fadeSettle: true }]];
			}
			const span = createPendingPolishSpan(event.anchorOffset, trimmed);
			if (!span) {
				return [IDLE_VOICE_STATE, [{ type: "clearLivePreview" }]];
			}
			return [
				{
					kind: "polishing",
					opId: state.opId,
					draftKey: state.draftKey,
					span,
					deferredResult: null,
				},
				[
					{
						type: "commitPendingSpanAndStartPolish",
						opId: state.opId,
						text: trimmed,
						span,
						streamId: state.streamId,
					},
				],
			];
		}

		case "escapePressed":
		case "micButtonPressed":
			return [state, []];

		case "editorEdited": {
			if (state.kind !== "polishing") return [state, []];
			const outcome = trackSpanEdit(
				state.span,
				event.prevText,
				event.nextText,
				event.prevSelStart,
				event.prevSelEnd,
				event.nextSelStart,
				event.nextSelEnd,
			);
			if (outcome.kind === "unchanged") {
				const moved = outcome.span.start !== state.span.start || outcome.span.end !== state.span.end;
				return [{ ...state, span: outcome.span }, moved ? [{ type: "updatePendingSpan", span: outcome.span }] : []];
			}
			return [
				IDLE_VOICE_STATE,
				[
					{ type: "abortPolish", opId: state.opId, reason: "edited_inside" },
					{ type: "settlePendingSpanToPrimary", fadeSettle: false },
				],
			];
		}

		case "polishResponse": {
			if (state.kind !== "polishing" || state.opId !== event.opId || state.draftKey !== event.draftKey) {
				return [state, []];
			}
			const polished = event.polishedText?.trim() ? event.polishedText : null;
			if (!polished) {
				const reason = event.fallbackReason ?? "network_error";
				return [
					IDLE_VOICE_STATE,
					[
						{ type: "settlePendingSpanToPrimary", fadeSettle: true },
						{ type: "logFallback", opId: state.opId, reason },
					],
				];
			}
			if (event.imeComposing) {
				return [{ ...state, deferredResult: polished }, []];
			}
			return applyVerifiedPolish(state.opId, state.span, polished, event.editorText, event.selStart, event.selEnd);
		}

		case "imeCompositionEnded": {
			if (state.kind !== "polishing" || !state.deferredResult) return [state, []];
			return applyVerifiedPolish(
				state.opId,
				state.span,
				state.deferredResult,
				event.editorText,
				event.selStart,
				event.selEnd,
			);
		}

		case "polishTimeout4s":
			if (state.kind !== "polishing" || state.opId !== event.opId || state.deferredResult !== null) {
				return [state, []];
			}
			return [
				IDLE_VOICE_STATE,
				[
					{ type: "abortPolish", opId: state.opId, reason: "timeout_4s" },
					{ type: "settlePendingSpanToPrimary", fadeSettle: true },
					{ type: "logFallback", opId: state.opId, reason: "timeout_4s" },
				],
			];

		case "submitted":
			if (state.kind !== "polishing") return [state, []];
			return [
				IDLE_VOICE_STATE,
				[
					{ type: "abortPolish", opId: state.opId, reason: "sent" },
					{ type: "settlePendingSpanToPrimary", fadeSettle: false },
				],
			];

		case "draftSwitched":
			if (state.kind === "idle") return [state, []];
			if (state.draftKey === event.nextDraftKey) return [state, []];
			if (state.kind === "polishing") {
				return [
					IDLE_VOICE_STATE,
					[
						{ type: "abortPolish", opId: state.opId, reason: "draft_switched" },
						{ type: "settlePendingSpanToPrimary", fadeSettle: false },
					],
				];
			}
			return [IDLE_VOICE_STATE, [{ type: "cancelStream", streamId: state.streamId }, { type: "clearLivePreview" }]];

		case "disabledOrCleared":
			if (state.kind === "idle") return [state, []];
			if (state.kind === "polishing") {
				return [
					IDLE_VOICE_STATE,
					[
						{ type: "abortPolish", opId: state.opId, reason: "disabled" },
						{ type: "settlePendingSpanToPrimary", fadeSettle: false },
					],
				];
			}
			return [IDLE_VOICE_STATE, [{ type: "cancelStream", streamId: state.streamId }, { type: "clearLivePreview" }]];

		default: {
			const _exhaustive: never = event;
			return _exhaustive;
		}
	}
}
