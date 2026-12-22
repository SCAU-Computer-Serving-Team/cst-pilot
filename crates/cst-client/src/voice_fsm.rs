//! Pure explicit finite state machine and `PendingPolishSpan` offset tracker for two-layer
//! voice input (`Idle` / `Recording` / `FlushingLocal` / `Polishing`).
//!
//! Zero UI, async, or I/O dependencies. All text offsets use UTF-16 code units so Rust
//! (`cst-desktop`) and TypeScript (`src/web/frontend/app/voice/voice-fsm.ts`) produce
//! bit-for-bit identical transitions across ASCII, CJK, and surrogate-pair emoji.

use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};

/// Local wall-clock hard deadline for cloud AI text polishing (4 seconds from entering `Polishing`).
pub const VOICE_POLISH_HARD_TIMEOUT_MS: u64 = 4_000;

/// Refinement type for non-zero monotonically increasing voice operation IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VoiceOpId(NonZeroU64);

impl VoiceOpId {
    pub fn new(raw: u64) -> Option<Self> {
        NonZeroU64::new(raw).map(Self)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// Counts UTF-16 code units in `text`, matching JavaScript `string.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Converts a UTF-8 byte offset in `text` to a UTF-16 code unit offset.
pub fn utf8_to_utf16_offset(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    let mut boundary = clamped;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    text[..boundary].encode_utf16().count()
}

/// Converts a UTF-16 code unit offset in `text` to a UTF-8 byte offset.
/// Returns `None` if `utf16_offset` lands inside a surrogate pair or past the end.
pub fn utf16_to_utf8_offset(text: &str, utf16_offset: usize) -> Option<usize> {
    if utf16_offset == 0 {
        return Some(0);
    }
    let mut u16_acc = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_acc == utf16_offset {
            return Some(byte_idx);
        }
        u16_acc += ch.len_utf16();
        if u16_acc > utf16_offset {
            return None;
        }
    }
    if u16_acc == utf16_offset {
        Some(text.len())
    } else {
        None
    }
}

/// Slices `text` using half-open UTF-16 code unit bounds `[start, end)`.
pub fn slice_utf16(text: &str, start: usize, end: usize) -> Option<&str> {
    if start > end {
        return None;
    }
    let start_b = utf16_to_utf8_offset(text, start)?;
    let end_b = utf16_to_utf8_offset(text, end)?;
    text.get(start_b..end_b)
}

/// Refinement type anchoring a pending voice transcript span `[start, end)` (UTF-16 offsets)
/// inside the composer while cloud AI polishing is in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPolishSpan {
    pub start: usize,
    pub end: usize,
    pub expected_text: String,
}

impl PendingPolishSpan {
    /// Constructs a valid non-empty span. Returns `None` if `expected_text` is empty or overflows.
    pub fn new(start: usize, expected_text: impl Into<String>) -> Option<Self> {
        let expected_text = expected_text.into();
        if expected_text.is_empty() {
            return None;
        }
        let len_u16 = utf16_len(&expected_text);
        let end = start.checked_add(len_u16)?;
        Some(Self {
            start,
            end,
            expected_text,
        })
    }

    pub fn matches_editor(&self, editor_text: &str) -> bool {
        slice_utf16(editor_text, self.start, self.end) == Some(self.expected_text.as_str())
    }
}

/// Outcome of evaluating an atomic editor text change against an anchored `PendingPolishSpan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanEditOutcome {
    /// The voice span remained untouched; anchor offsets were preserved or shifted.
    Unchanged(PendingPolishSpan),
    /// The edit touched or crossed `[start, end)` and invalidated pending polishing.
    Invalidated,
}

/// Tracks whether a single editor mutation left `span` untouched.
///
/// Using both pre-edit selection `[prev_sel_start, prev_sel_end]` and post-edit selection
/// `[next_sel_start, next_sel_end]` distinguishes boundary edits even when adjacent characters
/// are identical (e.g. Backspace vs Delete at `span.start` or `span.end`).
pub fn track_span_edit(
    span: &PendingPolishSpan,
    prev_text: &str,
    next_text: &str,
    prev_sel_start: usize,
    prev_sel_end: usize,
    next_sel_start: usize,
    next_sel_end: usize,
) -> SpanEditOutcome {
    if prev_text == next_text {
        return if span.matches_editor(next_text) {
            SpanEditOutcome::Unchanged(span.clone())
        } else {
            SpanEditOutcome::Invalidated
        };
    }

    let prev_len = utf16_len(prev_text);
    if span.end > prev_len || !span.matches_editor(prev_text) {
        return SpanEditOutcome::Invalidated;
    }

    let Some(prev_before) = slice_utf16(prev_text, 0, span.start) else {
        return SpanEditOutcome::Invalidated;
    };
    let Some(prev_after) = slice_utf16(prev_text, span.end, prev_len) else {
        return SpanEditOutcome::Invalidated;
    };

    let next_len = utf16_len(next_text);
    let delta = next_len as isize - prev_len as isize;
    let span_len = span.end - span.start;

    // 1. Strictly before span: edit selection ended at or before `span.start`, post-edit caret
    //    stayed at or before shifted `next_start`, and `expected_text + prev_after` is intact.
    if prev_sel_end <= span.start {
        let shifted_start_i = span.start as isize + delta;
        if shifted_start_i >= 0 {
            let next_start = shifted_start_i as usize;
            if next_sel_end <= next_start
                && let Some(next_end) = next_start.checked_add(span_len)
                && next_end <= next_len
                && slice_utf16(next_text, next_start, next_end) == Some(span.expected_text.as_str())
                && slice_utf16(next_text, next_end, next_len) == Some(prev_after)
            {
                return SpanEditOutcome::Unchanged(PendingPolishSpan {
                    start: next_start,
                    end: next_end,
                    expected_text: span.expected_text.clone(),
                });
            }
        }
    }

    // 2. Strictly after span: edit selection started at or after `span.end`, post-edit caret
    //    stayed at or after `span.end`, and `prev_before + expected_text` is intact.
    if prev_sel_start >= span.end
        && next_sel_start >= span.end
        && span.end <= next_len
        && slice_utf16(next_text, 0, span.start) == Some(prev_before)
        && slice_utf16(next_text, span.start, span.end) == Some(span.expected_text.as_str())
    {
        return SpanEditOutcome::Unchanged(span.clone());
    }

    SpanEditOutcome::Invalidated
}

/// Computes the post-replacement UTF-16 selection when `[span.start, span.end)` is replaced by
/// `replacement`.
pub fn compute_replacement_selection(
    span: &PendingPolishSpan,
    replacement: &str,
    sel_start: usize,
    sel_end: usize,
) -> (usize, usize) {
    let old_len = span.end - span.start;
    let new_len = utf16_len(replacement);
    let delta = new_len as isize - old_len as isize;
    let map_pos = |pos: usize| -> usize {
        if pos <= span.start {
            pos
        } else if pos >= span.end {
            (pos as isize + delta).max(0) as usize
        } else {
            span.start + new_len
        }
    };
    let next_start = map_pos(sel_start);
    let next_end = map_pos(sel_end).max(next_start);
    (next_start, next_end)
}

/// Short-sentence bypass length limit (pure Chinese <= 5 chars without ASCII/symbols/cues).
pub const VOICE_SHORT_BYPASS_MAX_CHARS: usize = 5;

const VOICE_FILLER_OR_CORRECTION_CUES: &[&str] = &[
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
];

/// Returns `true` when `raw_text` should skip cloud polishing and commit directly:
/// - Empty / whitespace only
/// - Pure slash command (`/skill:...`, `/compact`, `/tree`, etc.)
/// - Pure Chinese `<= 5` chars with no ASCII alphanumerics/symbols and no filler/correction cues.
pub fn should_bypass_polish(raw_text: &str) -> bool {
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with('/') && !trimmed.chars().any(char::is_whitespace) {
        return true;
    }
    if trimmed.chars().count() > VOICE_SHORT_BYPASS_MAX_CHARS {
        return false;
    }
    if !trimmed.chars().all(|c| {
        ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || matches!(c, '，' | '。' | '？' | '！' | '、' | '；' | '：')
    }) {
        return false;
    }
    if VOICE_FILLER_OR_CORRECTION_CUES
        .iter()
        .any(|cue| trimmed.contains(cue))
    {
        return false;
    }
    true
}

/// Reason a cloud polish operation was invalidated or fell back to local raw text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoicePolishReason {
    EditedInside,
    Sent,
    DraftSwitched,
    #[serde(rename = "timeout_4s")]
    Timeout4s,
    NoProvider,
    GuardRejected,
    ProviderError,
    ShortBypass,
    NetworkError,
    FinalVerifyMismatch,
    Disabled,
}

impl VoicePolishReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EditedInside => "edited_inside",
            Self::Sent => "sent",
            Self::DraftSwitched => "draft_switched",
            Self::Timeout4s => "timeout_4s",
            Self::NoProvider => "no_provider",
            Self::GuardRejected => "guard_rejected",
            Self::ProviderError => "provider_error",
            Self::ShortBypass => "short_bypass",
            Self::NetworkError => "network_error",
            Self::FinalVerifyMismatch => "final_verify_mismatch",
            Self::Disabled => "disabled",
        }
    }
}

/// Explicit 4-state voice FSM (illegal state combinations are unrepresentable).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum VoiceFsmState {
    #[default]
    Idle,
    Recording {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "draftKey")]
        draft_key: String,
        #[serde(rename = "startedByHold")]
        started_by_hold: bool,
        #[serde(rename = "liveText")]
        live_text: String,
        #[serde(rename = "streamId")]
        stream_id: Option<String>,
    },
    FlushingLocal {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "draftKey")]
        draft_key: String,
        #[serde(rename = "liveText")]
        live_text: String,
        #[serde(rename = "streamId")]
        stream_id: Option<String>,
    },
    Polishing {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "draftKey")]
        draft_key: String,
        span: PendingPolishSpan,
        #[serde(rename = "deferredResult")]
        deferred_result: Option<String>,
    },
}

impl VoiceFsmState {
    pub fn ui_phase(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Recording { .. } => "recording",
            Self::FlushingLocal { .. } => "flushing",
            Self::Polishing { .. } => "polishing",
        }
    }

    pub fn hides_caret(&self) -> bool {
        matches!(self, Self::Recording { .. } | Self::FlushingLocal { .. })
    }

    pub fn blocks_submit(&self) -> bool {
        matches!(self, Self::Recording { .. } | Self::FlushingLocal { .. })
    }

    pub fn pending_span(&self) -> Option<&PendingPolishSpan> {
        match self {
            Self::Polishing { span, .. } => Some(span),
            Self::Idle | Self::Recording { .. } | Self::FlushingLocal { .. } => None,
        }
    }
}

/// Input events accepted by the pure voice state machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum VoiceFsmEvent {
    StartRecording {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "draftKey")]
        draft_key: String,
        #[serde(rename = "startedByHold")]
        started_by_hold: bool,
    },
    StreamReady {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "streamId")]
        stream_id: String,
    },
    PartialTranscript {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        text: String,
    },
    /// Normal stop (re-press hotkey, hold release, or max duration).
    StopNormal {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
    },
    /// Active cutoff via `■` button or `Esc` during recording. Preserves recognized `live_text`.
    StopCutoff {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "anchorOffset")]
        anchor_offset: usize,
        #[serde(rename = "canPolish")]
        can_polish: bool,
    },
    /// Capture or transport error during recording / flushing.
    CaptureFailed {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
    },
    /// Local STT flush returned final raw text (and optional 0ms speculative polish hit).
    LocalFinished {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "rawText")]
        raw_text: String,
        #[serde(rename = "speculativePolished")]
        speculative_polished: Option<String>,
        #[serde(rename = "anchorOffset")]
        anchor_offset: usize,
        #[serde(rename = "canPolish")]
        can_polish: bool,
    },
    /// Pressing `Esc` outside of recording (must be a no-op during `Polishing`).
    EscapePressed,
    /// Clicking mic/loader button while busy (must be a no-op during `Polishing`).
    MicButtonPressed,
    /// Editor mutated while user is typing/pasting/deleting.
    EditorEdited {
        #[serde(rename = "prevText")]
        prev_text: String,
        #[serde(rename = "nextText")]
        next_text: String,
        #[serde(rename = "prevSelStart")]
        prev_sel_start: usize,
        #[serde(rename = "prevSelEnd")]
        prev_sel_end: usize,
        #[serde(rename = "nextSelStart")]
        next_sel_start: usize,
        #[serde(rename = "nextSelEnd")]
        next_sel_end: usize,
    },
    /// Cloud polish response arrived before the 4s local deadline.
    PolishResponse {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        #[serde(rename = "draftKey")]
        draft_key: String,
        #[serde(rename = "polishedText")]
        polished_text: Option<String>,
        #[serde(rename = "fallbackReason")]
        fallback_reason: Option<VoicePolishReason>,
        #[serde(rename = "editorText")]
        editor_text: String,
        #[serde(rename = "selStart")]
        sel_start: usize,
        #[serde(rename = "selEnd")]
        sel_end: usize,
        #[serde(rename = "imeComposing")]
        ime_composing: bool,
    },
    /// IME composition ended; flushes deferred polish replacement if pending and valid.
    ImeCompositionEnded {
        #[serde(rename = "editorText")]
        editor_text: String,
        #[serde(rename = "selStart")]
        sel_start: usize,
        #[serde(rename = "selEnd")]
        sel_end: usize,
    },
    /// Local 4-second wall-clock timer fired from the moment `Polishing` started.
    PolishTimeout4s {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
    },
    /// Composer submitted the message while polishing (or otherwise active).
    Submitted,
    /// Active draft switched to another conversation/home draft.
    DraftSwitched {
        #[serde(rename = "nextDraftKey")]
        next_draft_key: String,
    },
    /// Voice feature disabled or composer force-cleared.
    DisabledOrCleared,
}

/// Deterministic side effects returned by `transition` for the host UI / runtime to execute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum VoiceFsmEffect {
    UpdateLivePreview {
        text: String,
    },
    ClearLivePreview,
    CancelStream {
        #[serde(rename = "streamId")]
        stream_id: Option<String>,
    },
    CommitFinalText {
        text: String,
        #[serde(rename = "fadeSettle")]
        fade_settle: bool,
    },
    CommitPendingSpanAndStartPolish {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        text: String,
        span: PendingPolishSpan,
        #[serde(rename = "streamId")]
        stream_id: Option<String>,
    },
    UpdatePendingSpan {
        span: PendingPolishSpan,
    },
    ReplacePendingSpan {
        start: usize,
        end: usize,
        text: String,
        #[serde(rename = "nextSelStart")]
        next_sel_start: usize,
        #[serde(rename = "nextSelEnd")]
        next_sel_end: usize,
        #[serde(rename = "fadeSettle")]
        fade_settle: bool,
    },
    SettlePendingSpanToPrimary {
        #[serde(rename = "fadeSettle")]
        fade_settle: bool,
    },
    AbortPolish {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        reason: VoicePolishReason,
    },
    LogFallback {
        #[serde(rename = "opId")]
        op_id: VoiceOpId,
        reason: VoicePolishReason,
    },
}

/// Pure, exhaustive transition function for the voice input FSM.
pub fn transition(
    state: VoiceFsmState,
    event: VoiceFsmEvent,
) -> (VoiceFsmState, Vec<VoiceFsmEffect>) {
    match event {
        VoiceFsmEvent::StartRecording {
            op_id,
            draft_key,
            started_by_hold,
        } => match state {
            VoiceFsmState::Idle => (
                VoiceFsmState::Recording {
                    op_id,
                    draft_key,
                    started_by_hold,
                    live_text: String::new(),
                    stream_id: None,
                },
                Vec::new(),
            ),
            VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::StreamReady { op_id, stream_id } => match state {
            VoiceFsmState::Recording {
                op_id: cur_id,
                draft_key,
                started_by_hold,
                live_text,
                ..
            } if cur_id == op_id => (
                VoiceFsmState::Recording {
                    op_id: cur_id,
                    draft_key,
                    started_by_hold,
                    live_text,
                    stream_id: Some(stream_id),
                },
                Vec::new(),
            ),
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::PartialTranscript { op_id, text } => match state {
            VoiceFsmState::Recording {
                op_id: cur_id,
                draft_key,
                started_by_hold,
                stream_id,
                ..
            } if cur_id == op_id => {
                let mut effects = Vec::new();
                if text.is_empty() {
                    effects.push(VoiceFsmEffect::ClearLivePreview);
                } else {
                    effects.push(VoiceFsmEffect::UpdateLivePreview { text: text.clone() });
                }
                (
                    VoiceFsmState::Recording {
                        op_id: cur_id,
                        draft_key,
                        started_by_hold,
                        live_text: text,
                        stream_id,
                    },
                    effects,
                )
            }
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::StopNormal { op_id } => match state {
            VoiceFsmState::Recording {
                op_id: cur_id,
                draft_key,
                live_text,
                stream_id,
                ..
            } if cur_id == op_id => (
                VoiceFsmState::FlushingLocal {
                    op_id: cur_id,
                    draft_key,
                    live_text,
                    stream_id,
                },
                Vec::new(),
            ),
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::StopCutoff {
            op_id,
            anchor_offset,
            can_polish,
        } => match state {
            VoiceFsmState::Recording {
                op_id: cur_id,
                draft_key,
                live_text,
                stream_id,
                ..
            } if cur_id == op_id => {
                let mut effects = vec![VoiceFsmEffect::CancelStream {
                    stream_id: stream_id.clone(),
                }];
                let trimmed = live_text.trim().to_owned();
                if trimmed.is_empty() {
                    effects.push(VoiceFsmEffect::ClearLivePreview);
                    return (VoiceFsmState::Idle, effects);
                }
                if !can_polish {
                    effects.push(VoiceFsmEffect::CommitFinalText {
                        text: trimmed,
                        fade_settle: false,
                    });
                    return (VoiceFsmState::Idle, effects);
                }
                let Some(span) = PendingPolishSpan::new(anchor_offset, trimmed.clone()) else {
                    effects.push(VoiceFsmEffect::ClearLivePreview);
                    return (VoiceFsmState::Idle, effects);
                };
                effects.push(VoiceFsmEffect::CommitPendingSpanAndStartPolish {
                    op_id: cur_id,
                    text: trimmed,
                    span: span.clone(),
                    stream_id,
                });
                (
                    VoiceFsmState::Polishing {
                        op_id: cur_id,
                        draft_key,
                        span,
                        deferred_result: None,
                    },
                    effects,
                )
            }
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::CaptureFailed { op_id } => match state {
            VoiceFsmState::Recording {
                op_id: cur_id,
                stream_id,
                ..
            }
            | VoiceFsmState::FlushingLocal {
                op_id: cur_id,
                stream_id,
                ..
            } if cur_id == op_id => (
                VoiceFsmState::Idle,
                vec![
                    VoiceFsmEffect::CancelStream { stream_id },
                    VoiceFsmEffect::ClearLivePreview,
                ],
            ),
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::LocalFinished {
            op_id,
            raw_text,
            speculative_polished,
            anchor_offset,
            can_polish,
        } => match state {
            VoiceFsmState::FlushingLocal {
                op_id: cur_id,
                draft_key,
                stream_id,
                ..
            } if cur_id == op_id => {
                let trimmed = raw_text.trim().to_owned();
                if trimmed.is_empty() {
                    return (VoiceFsmState::Idle, vec![VoiceFsmEffect::ClearLivePreview]);
                }
                if !can_polish {
                    return (
                        VoiceFsmState::Idle,
                        vec![VoiceFsmEffect::CommitFinalText {
                            text: trimmed,
                            fade_settle: false,
                        }],
                    );
                }
                if let Some(spec) = speculative_polished
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                {
                    return (
                        VoiceFsmState::Idle,
                        vec![VoiceFsmEffect::CommitFinalText {
                            text: spec,
                            fade_settle: true,
                        }],
                    );
                }
                let Some(span) = PendingPolishSpan::new(anchor_offset, trimmed.clone()) else {
                    return (VoiceFsmState::Idle, vec![VoiceFsmEffect::ClearLivePreview]);
                };
                (
                    VoiceFsmState::Polishing {
                        op_id: cur_id,
                        draft_key,
                        span: span.clone(),
                        deferred_result: None,
                    },
                    vec![VoiceFsmEffect::CommitPendingSpanAndStartPolish {
                        op_id: cur_id,
                        text: trimmed,
                        span,
                        stream_id,
                    }],
                )
            }
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        // Polishing is explicitly non-interruptible by Esc or clicking the mic/loader button.
        VoiceFsmEvent::EscapePressed | VoiceFsmEvent::MicButtonPressed => match state {
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::EditorEdited {
            prev_text,
            next_text,
            prev_sel_start,
            prev_sel_end,
            next_sel_start,
            next_sel_end,
        } => match state {
            VoiceFsmState::Polishing {
                op_id,
                draft_key,
                span,
                deferred_result,
            } => match track_span_edit(
                &span,
                &prev_text,
                &next_text,
                prev_sel_start,
                prev_sel_end,
                next_sel_start,
                next_sel_end,
            ) {
                SpanEditOutcome::Unchanged(next_span) => {
                    let mut effects = Vec::new();
                    if next_span != span {
                        effects.push(VoiceFsmEffect::UpdatePendingSpan {
                            span: next_span.clone(),
                        });
                    }
                    (
                        VoiceFsmState::Polishing {
                            op_id,
                            draft_key,
                            span: next_span,
                            deferred_result,
                        },
                        effects,
                    )
                }
                SpanEditOutcome::Invalidated => (
                    VoiceFsmState::Idle,
                    vec![
                        VoiceFsmEffect::AbortPolish {
                            op_id,
                            reason: VoicePolishReason::EditedInside,
                        },
                        VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle: false },
                    ],
                ),
            },
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::PolishResponse {
            op_id,
            draft_key,
            polished_text,
            fallback_reason,
            editor_text,
            sel_start,
            sel_end,
            ime_composing,
        } => match state {
            VoiceFsmState::Polishing {
                op_id: cur_id,
                draft_key: cur_draft,
                span,
                ..
            } if cur_id == op_id && cur_draft == draft_key => {
                let Some(polished) = polished_text.filter(|t| !t.trim().is_empty()) else {
                    let reason = fallback_reason.unwrap_or(VoicePolishReason::NetworkError);
                    return (
                        VoiceFsmState::Idle,
                        vec![
                            VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle: true },
                            VoiceFsmEffect::LogFallback {
                                op_id: cur_id,
                                reason,
                            },
                        ],
                    );
                };
                if ime_composing {
                    return (
                        VoiceFsmState::Polishing {
                            op_id: cur_id,
                            draft_key: cur_draft,
                            span,
                            deferred_result: Some(polished),
                        },
                        Vec::new(),
                    );
                }
                apply_verified_polish(cur_id, &span, &polished, &editor_text, sel_start, sel_end)
            }
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::ImeCompositionEnded {
            editor_text,
            sel_start,
            sel_end,
        } => match state {
            VoiceFsmState::Polishing {
                op_id,
                draft_key,
                span,
                deferred_result,
            } => match deferred_result {
                Some(polished) => {
                    apply_verified_polish(op_id, &span, &polished, &editor_text, sel_start, sel_end)
                }
                None => (
                    VoiceFsmState::Polishing {
                        op_id,
                        draft_key,
                        span,
                        deferred_result: None,
                    },
                    Vec::new(),
                ),
            },
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::PolishTimeout4s { op_id } => match state {
            VoiceFsmState::Polishing {
                op_id: cur_id,
                deferred_result: None,
                ..
            } if cur_id == op_id => (
                VoiceFsmState::Idle,
                vec![
                    VoiceFsmEffect::AbortPolish {
                        op_id: cur_id,
                        reason: VoicePolishReason::Timeout4s,
                    },
                    VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle: true },
                    VoiceFsmEffect::LogFallback {
                        op_id: cur_id,
                        reason: VoicePolishReason::Timeout4s,
                    },
                ],
            ),
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. }
            | VoiceFsmState::Polishing { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::Submitted => match state {
            VoiceFsmState::Polishing { op_id, .. } => (
                VoiceFsmState::Idle,
                vec![
                    VoiceFsmEffect::AbortPolish {
                        op_id,
                        reason: VoicePolishReason::Sent,
                    },
                    VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle: false },
                ],
            ),
            VoiceFsmState::Idle
            | VoiceFsmState::Recording { .. }
            | VoiceFsmState::FlushingLocal { .. } => (state, Vec::new()),
        },

        VoiceFsmEvent::DraftSwitched { next_draft_key } => match state {
            VoiceFsmState::Idle => (VoiceFsmState::Idle, Vec::new()),
            VoiceFsmState::Recording {
                ref draft_key,
                ref stream_id,
                ..
            }
            | VoiceFsmState::FlushingLocal {
                ref draft_key,
                ref stream_id,
                ..
            } => {
                if *draft_key == next_draft_key {
                    (state, Vec::new())
                } else {
                    (
                        VoiceFsmState::Idle,
                        vec![
                            VoiceFsmEffect::CancelStream {
                                stream_id: stream_id.clone(),
                            },
                            VoiceFsmEffect::ClearLivePreview,
                        ],
                    )
                }
            }
            VoiceFsmState::Polishing {
                op_id,
                ref draft_key,
                ..
            } => {
                if *draft_key == next_draft_key {
                    (state, Vec::new())
                } else {
                    (
                        VoiceFsmState::Idle,
                        vec![
                            VoiceFsmEffect::AbortPolish {
                                op_id,
                                reason: VoicePolishReason::DraftSwitched,
                            },
                            VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle: false },
                        ],
                    )
                }
            }
        },

        VoiceFsmEvent::DisabledOrCleared => match state {
            VoiceFsmState::Idle => (VoiceFsmState::Idle, Vec::new()),
            VoiceFsmState::Recording { stream_id, .. }
            | VoiceFsmState::FlushingLocal { stream_id, .. } => (
                VoiceFsmState::Idle,
                vec![
                    VoiceFsmEffect::CancelStream { stream_id },
                    VoiceFsmEffect::ClearLivePreview,
                ],
            ),
            VoiceFsmState::Polishing { op_id, .. } => (
                VoiceFsmState::Idle,
                vec![
                    VoiceFsmEffect::AbortPolish {
                        op_id,
                        reason: VoicePolishReason::Disabled,
                    },
                    VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle: false },
                ],
            ),
        },
    }
}

fn apply_verified_polish(
    op_id: VoiceOpId,
    span: &PendingPolishSpan,
    polished: &str,
    editor_text: &str,
    sel_start: usize,
    sel_end: usize,
) -> (VoiceFsmState, Vec<VoiceFsmEffect>) {
    if !span.matches_editor(editor_text) {
        return (
            VoiceFsmState::Idle,
            vec![
                VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle: false },
                VoiceFsmEffect::LogFallback {
                    op_id,
                    reason: VoicePolishReason::FinalVerifyMismatch,
                },
            ],
        );
    }
    let (next_sel_start, next_sel_end) =
        compute_replacement_selection(span, polished, sel_start, sel_end);
    (
        VoiceFsmState::Idle,
        vec![VoiceFsmEffect::ReplacePendingSpan {
            start: span.start,
            end: span.end,
            text: polished.to_owned(),
            next_sel_start,
            next_sel_end,
            fade_settle: true,
        }],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn op(n: u64) -> VoiceOpId {
        VoiceOpId::new(n).unwrap()
    }

    #[test]
    fn repeated_char_boundary_delete_vs_backspace_is_exact() {
        // "AA" + "AB" + "BB", span is [2, 4) == "AB"
        let span = PendingPolishSpan::new(2, "AB").unwrap();
        let prev = "AAABBB";

        // Backspace at start=2 removes index 1 ('A' before span), caret moves to 1 -> allowed
        let res_bs_start = track_span_edit(&span, prev, "AABBB", 2, 2, 1, 1);
        assert_eq!(
            res_bs_start,
            SpanEditOutcome::Unchanged(PendingPolishSpan::new(1, "AB").unwrap())
        );

        // Delete at start=2 removes index 2 ('A' inside span), caret stays at 2 -> invalidated!
        let res_del_start = track_span_edit(&span, prev, "AABBB", 2, 2, 2, 2);
        assert_eq!(res_del_start, SpanEditOutcome::Invalidated);

        // Delete at end=4 removes index 4 ('B' after span), caret stays at 4 -> allowed
        let res_del_end = track_span_edit(&span, prev, "AAABB", 4, 4, 4, 4);
        assert_eq!(res_del_end, SpanEditOutcome::Unchanged(span.clone()));

        // Backspace at end=4 removes index 3 ('B' inside span), caret moves to 3 -> invalidated!
        let res_bs_end = track_span_edit(&span, prev, "AAABB", 4, 4, 3, 3);
        assert_eq!(res_bs_end, SpanEditOutcome::Invalidated);
    }

    #[test]
    fn emoji_utf16_offsets_roundtrip_and_replace_accurately() {
        let text = "😀前文语音片段后文";
        let start_u16 = utf8_to_utf16_offset(text, "😀前文".len());
        assert_eq!(start_u16, 4); // 😀 = 2 UTF-16 units, 前文 = 2 units
        let span = PendingPolishSpan::new(start_u16, "语音片段").unwrap();
        assert_eq!(span.end, 8);
        assert!(span.matches_editor(text));
        assert_eq!(utf16_to_utf8_offset(text, span.start), Some("😀前文".len()));
        assert_eq!(
            utf16_to_utf8_offset(text, span.end),
            Some("😀前文语音片段".len())
        );
        // Landing inside the surrogate pair must return None.
        assert_eq!(utf16_to_utf8_offset(text, 1), None);
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct DifferentialSuite {
        cases: Vec<DifferentialCase>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct DifferentialCase {
        name: String,
        steps: Vec<DifferentialStep>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct DifferentialStep {
        event: VoiceFsmEvent,
        expected_state: VoiceFsmState,
        expected_effects: Vec<VoiceFsmEffect>,
    }

    #[test]
    fn shared_differential_vectors_match_rust_fsm_exactly() {
        let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../src/test/fixtures/voice-fsm-vectors.json");
        let raw = std::fs::read_to_string(&fixture_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", fixture_path.display()));
        let suite: DifferentialSuite = serde_json::from_str(&raw).expect("valid fixture JSON");
        assert!(
            suite.cases.len() >= 10,
            "differential suite must cover >= 10 scenarios"
        );
        for case in suite.cases {
            let mut state = VoiceFsmState::Idle;
            for (idx, step) in case.steps.into_iter().enumerate() {
                let (next_state, effects) = transition(state, step.event);
                assert_eq!(
                    next_state, step.expected_state,
                    "case `{}` step {idx}: state mismatch",
                    case.name
                );
                assert_eq!(
                    effects, step.expected_effects,
                    "case `{}` step {idx}: effects mismatch",
                    case.name
                );
                state = next_state;
            }
        }
    }

    proptest! {
        #[test]
        fn prop_out_of_span_edits_preserve_span_and_replace_exact_range(
            before in "[a-zA-Z0-9甲乙😀]{0,8}",
            voice in "[a-zA-Z0-9语音乐😀]{1,12}",
            after in "[a-zA-Z0-9丙丁]{0,8}",
            insert_before in "[a-z0-9前]{1,6}",
            insert_after in "[a-z0-9后]{1,6}",
            polished in "[a-zA-Z0-9整理1\\.][a-zA-Z0-9整理1\\.\\n]{0,19}",
        ) {
            let initial = format!("{before}{voice}{after}");
            let start = utf16_len(&before);
            let span = PendingPolishSpan::new(start, voice.clone()).unwrap();
            let state = VoiceFsmState::Polishing {
                op_id: op(1),
                draft_key: "new".into(),
                span: span.clone(),
                deferred_result: None,
            };

            // Edit strictly before span at offset 0.
            let text_after_before_edit = format!("{insert_before}{initial}");
            let ins_b_len = utf16_len(&insert_before);
            let (state, _) = transition(
                state,
                VoiceFsmEvent::EditorEdited {
                    prev_text: initial.clone(),
                    next_text: text_after_before_edit.clone(),
                    prev_sel_start: 0,
                    prev_sel_end: 0,
                    next_sel_start: ins_b_len,
                    next_sel_end: ins_b_len,
                },
            );
            prop_assert_eq!(state.ui_phase(), "polishing");

            // Edit strictly after span at the end.
            let prev_len = utf16_len(&text_after_before_edit);
            let text_after_both = format!("{text_after_before_edit}{insert_after}");
            let next_len = utf16_len(&text_after_both);
            let (state, _) = transition(
                state,
                VoiceFsmEvent::EditorEdited {
                    prev_text: text_after_before_edit,
                    next_text: text_after_both.clone(),
                    prev_sel_start: prev_len,
                    prev_sel_end: prev_len,
                    next_sel_start: next_len,
                    next_sel_end: next_len,
                },
            );
            prop_assert_eq!(state.ui_phase(), "polishing");

            // Cloud polish returns -> must replace ONLY the original voice span.
            let (final_state, effects) = transition(
                state,
                VoiceFsmEvent::PolishResponse {
                    op_id: op(1),
                    draft_key: "new".into(),
                    polished_text: Some(polished.clone()),
                    fallback_reason: None,
                    editor_text: text_after_both.clone(),
                    sel_start: next_len,
                    sel_end: next_len,
                    ime_composing: false,
                },
            );
            prop_assert_eq!(final_state, VoiceFsmState::Idle);
            prop_assert_eq!(effects.len(), 1);
            match &effects[0] {
                VoiceFsmEffect::ReplacePendingSpan {
                    start: r_start,
                    end: r_end,
                    text: r_text,
                    next_sel_start,
                    next_sel_end,
                    ..
                } => {
                    let sb = utf16_to_utf8_offset(&text_after_both, *r_start).unwrap();
                    let eb = utf16_to_utf8_offset(&text_after_both, *r_end).unwrap();
                    let rebuilt = format!(
                        "{}{}{}",
                        &text_after_both[..sb],
                        r_text,
                        &text_after_both[eb..]
                    );
                    let expected = format!("{insert_before}{before}{polished}{after}{insert_after}");
                    prop_assert_eq!(rebuilt, expected);
                    let exp_caret = utf16_len(&format!("{insert_before}{before}{polished}{after}{insert_after}"));
                    prop_assert_eq!(*next_sel_start, exp_caret);
                    prop_assert_eq!(*next_sel_end, exp_caret);
                }
                other => prop_assert!(false, "unexpected effect: {other:?}"),
            }
        }

        #[test]
        fn prop_inside_span_edit_always_invalidates_and_never_replaces(
            before in "[a-z甲]{0,5}",
            voice_head in "[a-z语]{1,5}",
            voice_tail in "[a-z音]{1,5}",
            after in "[a-z丙]{0,5}",
            typed in "[X9]{1,3}",
        ) {
            let voice = format!("{voice_head}{voice_tail}");
            let initial = format!("{before}{voice}{after}");
            let start = utf16_len(&before);
            let split = start + utf16_len(&voice_head);
            let span = PendingPolishSpan::new(start, voice).unwrap();
            let state = VoiceFsmState::Polishing {
                op_id: op(7),
                draft_key: "s1".into(),
                span,
                deferred_result: None,
            };
            let edited = format!("{before}{voice_head}{typed}{voice_tail}{after}");
            let typed_len = utf16_len(&typed);
            let (next_state, effects) = transition(
                state,
                VoiceFsmEvent::EditorEdited {
                    prev_text: initial,
                    next_text: edited.clone(),
                    prev_sel_start: split,
                    prev_sel_end: split,
                    next_sel_start: split + typed_len,
                    next_sel_end: split + typed_len,
                },
            );
            prop_assert_eq!(&next_state, &VoiceFsmState::Idle);
            let aborted = matches!(
                effects.first(),
                Some(VoiceFsmEffect::AbortPolish {
                    reason: VoicePolishReason::EditedInside,
                    ..
                })
            );
            prop_assert!(aborted);

            // Late cloud response after invalidation MUST NOT modify text.
            let (after_late, late_effects) = transition(
                next_state,
                VoiceFsmEvent::PolishResponse {
                    op_id: op(7),
                    draft_key: "s1".into(),
                    polished_text: Some("不应写入".into()),
                    fallback_reason: None,
                    editor_text: edited,
                    sel_start: 0,
                    sel_end: 0,
                    ime_composing: false,
                },
            );
            prop_assert_eq!(after_late, VoiceFsmState::Idle);
            prop_assert!(late_effects.is_empty());
        }
    }
}
