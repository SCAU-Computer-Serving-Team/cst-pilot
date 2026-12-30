use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use chrono::{DateTime, Local};
use cst_client::tool_presenter::{
    SpecialToolView, ToolCallInput, ToolExecutionMeta, ToolResultInput,
};
use cst_client::{
    ClientError, ClientHandle, ComposerDraft, DraftKey, OutboxItem, OutboxItemState,
    SessionViewSnapshot,
};
use gpui::{
    EntityInputHandler as _, HighlightStyle, Hsla, Image, ImageSource, KeyDownEvent, ListAlignment,
    ListOffset, ListState, ObjectFit, Pixels, StyledImage as _, StyledText, TextRun,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::motion::{MotionStatus, Transition, transition_with_status};
use gpui_kit::base::text::TextViewStyle;
use gpui_kit::component::input::{Enter, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, Focusable as _,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, TestSupportExt, Window, div, img, px,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_surface};
use crate::theme::kbd_focus::KbdScrollTarget;
use crate::theme::motion::{DesktopTooltipExt as _, IconPressExt as _};
use crate::theme::smooth_scroll::{
    SmoothWheelController, SmoothWheelEvent, SmoothWheelSettle, list_remaining_below_px,
    smooth_wheel_list,
};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, icon, layout,
    motion, radius, scale, space,
};
use crate::tools::bitlocker_card::{
    PendingBitLockerPrompt, SecretInput, SecretInputEvent, find_pending_bitlocker_request,
};
use crate::tools::codemode_card::{CodemodeCardProps, render_codemode_card};
use crate::tools::normal_card::{render_normal_tool_card_with_args, render_normal_tool_row_inert};
use crate::tools::{SpecialToolDispatchProps, render_special_tool_component};
use crate::workbench::image_viewer::{
    LightboxImageTarget, LightboxQueueEntry, LightboxReadOnlyQueue, gpui_image_from_bytes,
    gpui_image_from_handle, render_env_corner_badge,
};
use crate::workbench::markdown_view::{
    CopyFeedbackTracker, MarkdownStreamStore, build_markdown_style, render_copyable_text_block,
    render_copyable_text_block_inert,
};
use crate::workbench::turn_segments::{
    ConversationPart, ImageContentPart, SpecialToolKind, SplitTurnOutput, ToolCallPart,
    ToolResults, Turn, TurnEntry, TurnPart, TurnSegment, TurnSegmentKind, VisibleRenderPart,
    build_turn_segments_with_results, extract_message_text, extract_user_images,
    format_duration_zh, format_live_duration_zh, group_turns_and_results, group_visible_parts,
    is_standalone_tool, process_segment_label, render_running_light_label_with_scale,
    segment_is_running, split_turn,
};

pub const DEFAULT_VISIBLE_TURN_WINDOW: usize = 30;
const LOCATE_HOLD_MS: f32 = 1300.0;
const LOCATE_FADE_MS: f32 = 500.0;
const LOCATE_TOTAL_MS: u64 = 1800;

#[derive(Debug, Clone)]
struct LocateHighlightState {
    session_id: String,
    entry_id: String,
    query: String,
    started_at: Option<Instant>,
    scroll_applied: bool,
}

#[derive(Debug, Clone)]
struct LocateTarget {
    turn_idx: usize,
    segment_anchor: Option<(usize, usize)>,
    tool_call_id: Option<String>,
    row: MessageListRowKind,
    codemode_page: Option<(String, usize)>,
}

fn find_locate_target(
    session: &SessionViewSnapshot,
    turns: &[Arc<PreparedTurn>],
    target_entry_id: &str,
) -> Option<LocateTarget> {
    let source_entries = if !session.entries.is_empty() {
        &session.entries
    } else {
        &session.messages
    };
    let tool_call_id: Option<String> = source_entries.iter().find_map(|raw| {
        let eid = raw.get("id").and_then(Value::as_str)?;
        if eid != target_entry_id {
            return None;
        }
        let msg = raw.get("message").unwrap_or(raw);
        if msg.get("role").and_then(Value::as_str) == Some("toolResult") {
            msg.get("toolCallId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        }
    });

    for (turn_idx, pt) in turns.iter().enumerate() {
        let matches = |entry: &TurnEntry| entry.id.as_deref() == Some(target_entry_id);
        let simple = |row| LocateTarget {
            turn_idx,
            segment_anchor: None,
            tool_call_id: None,
            row,
            codemode_page: None,
        };
        if pt.turn.user.as_ref().is_some_and(matches) {
            return Some(simple(MessageListRowKind::TurnUser { turn_idx }));
        }
        if pt.turn.compaction.as_ref().is_some_and(matches) {
            return Some(simple(MessageListRowKind::TurnCompaction { turn_idx }));
        }
        if pt.turn.summary.as_ref().is_some_and(matches) {
            return Some(simple(MessageListRowKind::TurnSummary { turn_idx }));
        }
        let assistant = pt.turn.assistants.iter().any(matches);
        if !assistant && tool_call_id.is_none() {
            continue;
        }
        if pt.split.as_ref().is_some_and(|split| {
            split.final_entry_id.as_deref() == Some(target_entry_id)
                && !split.final_text.trim().is_empty()
        }) {
            return Some(simple(MessageListRowKind::TurnFinalMarkdown { turn_idx }));
        }
        for (seg_idx, segment) in pt.segments.iter().enumerate() {
            let Some(part_idx) = segment.parts.iter().position(|part| match &tool_call_id {
                None => part.entry_key == target_entry_id,
                Some(id) => match &part.part {
                    ConversationPart::Tools(calls) => calls.iter().any(|c| c.id == *id),
                    ConversationPart::Special { call, .. } => call.id == *id,
                    _ => false,
                },
            }) else {
                continue;
            };
            let mut codemode_page = None;
            let row = if segment.kind == TurnSegmentKind::Process {
                MessageListRowKind::TurnProcessSegment { turn_idx, seg_idx }
            } else {
                let Some(visible_idx) =
                    pt.visible_groups[seg_idx]
                        .iter()
                        .position(|item| match item {
                            PreparedVisibleItem::Single { part_idx: idx } => *idx == part_idx,
                            PreparedVisibleItem::CodemodeGroup {
                                group_key,
                                part_indices,
                            } => {
                                if let Some(page) = part_indices.iter().position(|i| *i == part_idx)
                                {
                                    codemode_page = Some((group_key.clone(), page));
                                    true
                                } else {
                                    false
                                }
                            }
                        })
                else {
                    continue;
                };
                MessageListRowKind::TurnVisibleItem {
                    turn_idx,
                    seg_idx,
                    visible_idx,
                }
            };
            return Some(LocateTarget {
                turn_idx,
                segment_anchor: segment.expansion_anchor(),
                tool_call_id,
                row,
                codemode_page,
            });
        }
        if assistant {
            return Some(simple(MessageListRowKind::TurnAssistantError { turn_idx }));
        }
    }
    None
}

fn render_located_text(
    text: &str,
    query: &str,
    alpha: f32,
    base_color: gpui::Hsla,
    palette: &DesktopPalette,
) -> gpui::AnyElement {
    if alpha <= 0.01 || query.trim().is_empty() {
        return SharedString::from(text.to_owned()).into_any_element();
    }
    let Some(matched) = cst_search::match_query(text, query) else {
        return SharedString::from(text.to_owned()).into_any_element();
    };
    // `palette.accent_subtle` maps to `$accent-tint` (`#EEF2FF` light / `#1D284B` dark);
    // keep paragraph regular weight (`400`) without forcing bold (`02 > AFwRb`).
    let mut tint = palette.accent_subtle;
    tint.a *= alpha;
    let ink = motion::lerp_hsla(base_color, palette.accent_ink, alpha);
    let highlights: Vec<_> = cst_search::scalar_spans_to_byte_ranges(text, &matched.spans)
        .into_iter()
        .map(|range| {
            (
                range,
                HighlightStyle {
                    color: Some(ink),
                    background_color: Some(tint),
                    ..Default::default()
                },
            )
        })
        .collect();
    if highlights.is_empty() {
        SharedString::from(text.to_owned()).into_any_element()
    } else {
        StyledText::new(SharedString::from(text.to_owned()))
            .with_highlights(highlights)
            .into_any_element()
    }
}

#[derive(Debug, Clone)]
pub enum MessageListEvent {
    OpenLightbox(LightboxImageTarget),
    SwitchToSession(String),
    FocusComposer,
    RequestEditOutboxItem {
        session_id: String,
        client_message_id: String,
    },
    MissingCredentials {
        provider: String,
    },
    ErrorMessage(String),
    TopNotice(String),
    CancelBranchSummary(String),
}

struct InlineBubbleEdit {
    session_id: String,
    turn_key: String,
    user_entry_id: String,
    original_text: String,
    user_images: Vec<ImageContentPart>,
    textarea: Entity<TextareaState>,
    prior_focus: Option<gpui::FocusHandle>,
    resume_auto_follow: bool,
    edit_rev: u64,
    _subscription: Subscription,
}

const USER_BUBBLE_MAX_W: f32 = 640.0;
const USER_BUBBLE_MIN_CONTENT_W: f32 = 40.0;
const USER_BUBBLE_H_CHROME: f32 = 34.0; // 16px * 2 padding + 1px * 2 border
const USER_BUBBLE_V_CHROME: f32 = 26.0; // 12px * 2 padding + 1px * 2 border
const USER_BUBBLE_GAP: f32 = 8.0;
const USER_BUBBLE_IMG_W: f32 = 88.0;
const USER_BUBBLE_IMG_H: f32 = 68.0;
const USER_BUBBLE_TEXT_OPTICAL_PB: f32 = 2.0; // space::MICRO (`OHKyz` / `nFDt9`)
const USER_BUBBLE_CARET_HEADROOM: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct UserBubbleMetrics {
    max_bubble_w: f32,
    content_w: f32,
    images_w: f32,
    images_h: f32,
    text_slot_h: f32,
    target_w: f32,
    target_h: f32,
}

fn ceil_to_device_px(logical_px: f32, scale_factor: f32) -> f32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    (logical_px * scale).ceil() / scale
}

/// Computes deterministic user-bubble box metrics from shaped text metrics and attached image count,
/// matching `design/storybook.html` `@story:user-message` and `cst-pilot-desktop.pen` (`CpxAu` / `sZwTX`).
#[allow(clippy::too_many_arguments)]
fn compute_user_bubble_metrics(
    raw_max_line_w: f32,
    visual_lines: usize,
    has_text: bool,
    image_count: usize,
    is_editing: bool,
    available_row_w: f32,
    line_height_px: f32,
    scale_factor: f32,
) -> UserBubbleMetrics {
    let max_bubble_w = available_row_w.clamp(120.0, USER_BUBBLE_MAX_W);
    let max_content_w = (max_bubble_w - USER_BUBBLE_H_CHROME).max(USER_BUBBLE_MIN_CONTENT_W);

    let per_row = (((max_content_w + USER_BUBBLE_GAP) / (USER_BUBBLE_IMG_W + USER_BUBBLE_GAP))
        .floor() as usize)
        .max(1);
    let img_cols = if image_count > 0 {
        image_count.min(per_row)
    } else {
        0
    };
    let img_rows = if image_count > 0 {
        image_count.div_ceil(per_row)
    } else {
        0
    };
    let images_w = if img_cols > 0 {
        img_cols as f32 * USER_BUBBLE_IMG_W + (img_cols - 1) as f32 * USER_BUBBLE_GAP
    } else {
        0.0
    };
    let images_h = if img_rows > 0 {
        img_rows as f32 * USER_BUBBLE_IMG_H + (img_rows - 1) as f32 * USER_BUBBLE_GAP
    } else {
        0.0
    };

    let show_text = is_editing || has_text;
    let caret_headroom = if is_editing {
        USER_BUBBLE_CARET_HEADROOM
    } else {
        0.0
    };
    let text_content_w = if show_text {
        (raw_max_line_w + caret_headroom).clamp(USER_BUBBLE_MIN_CONTENT_W, max_content_w)
    } else {
        0.0
    };
    let min_content_w = if is_editing {
        USER_BUBBLE_MIN_CONTENT_W
    } else {
        0.0
    };
    let content_w = text_content_w
        .max(images_w)
        .clamp(min_content_w, max_content_w);

    let text_slot_h = if show_text {
        let lines = visual_lines.max(1) as f32;
        ceil_to_device_px(lines * line_height_px, scale_factor) + USER_BUBBLE_TEXT_OPTICAL_PB
    } else {
        0.0
    };
    let inner_h = if images_h > 0.0 && text_slot_h > 0.0 {
        images_h + USER_BUBBLE_GAP + text_slot_h
    } else {
        images_h + text_slot_h
    };
    let target_w = (content_w + USER_BUBBLE_H_CHROME)
        .max(USER_BUBBLE_MIN_CONTENT_W + USER_BUBBLE_H_CHROME)
        .min(max_bubble_w)
        .ceil();
    let target_h = (inner_h + USER_BUBBLE_V_CHROME)
        .max(line_height_px + USER_BUBBLE_TEXT_OPTICAL_PB + USER_BUBBLE_V_CHROME)
        .ceil();

    UserBubbleMetrics {
        max_bubble_w,
        content_w,
        images_w,
        images_h,
        text_slot_h,
        target_w,
        target_h,
    }
}

/// Synchronously measures user-bubble target width and wrapped height via GPUI's text shaper
/// before layout so entering edit mode, typing, and line wraps animate from Frame 0 without jump.
fn measure_user_bubble_layout(
    text: &str,
    image_count: usize,
    is_editing: bool,
    available_row_w: f32,
    window: &Window,
    cx: &App,
) -> UserBubbleMetrics {
    let scale_factor = window.scale_factor();
    let line_height_px = f32::from(scale::BODY.line_height);
    let has_text = !text.trim().is_empty();
    let show_text = is_editing || has_text;

    let mut font = window.text_style().font();
    font.family = DesktopThemeGlobal::current(cx).ui_font_family;
    font.weight = scale::BODY.weight;

    let mut raw_max_line_w: f32 = 0.0;
    if show_text {
        for raw_line in text.split('\n') {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            let run = TextRun {
                len: line.len(),
                font: font.clone(),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped_w = f32::from(
                window
                    .text_system()
                    .shape_line(line.to_owned().into(), scale::BODY.font_size, &[run], None)
                    .width,
            )
            .ceil();
            raw_max_line_w = raw_max_line_w.max(shaped_w);
        }
    }

    // Pass 1 resolves target `content_w` (considering both unwrapped text width and image grid width).
    let provisional = compute_user_bubble_metrics(
        raw_max_line_w,
        1,
        has_text,
        image_count,
        is_editing,
        available_row_w,
        line_height_px,
        scale_factor,
    );

    let mut visual_lines: usize = 0;
    if show_text {
        let wrap_w = px(provisional.content_w.max(USER_BUBBLE_MIN_CONTENT_W));
        for raw_line in text.split('\n') {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() {
                visual_lines += 1;
                continue;
            }
            let run = TextRun {
                len: line.len(),
                font: font.clone(),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line_wraps = window
                .text_system()
                .shape_text(
                    line.to_owned().into(),
                    scale::BODY.font_size,
                    &[run],
                    Some(wrap_w),
                    None,
                )
                .ok()
                .map(|wrapped| {
                    wrapped
                        .iter()
                        .map(|wl| wl.wrap_boundaries.len() + 1)
                        .sum::<usize>()
                        .max(1)
                })
                .unwrap_or(1);
            visual_lines += line_wraps;
        }
        visual_lines = visual_lines.max(1);
    }

    compute_user_bubble_metrics(
        raw_max_line_w,
        visual_lines,
        has_text,
        image_count,
        is_editing,
        available_row_w,
        line_height_px,
        scale_factor,
    )
}

pub(crate) fn is_real_entry_id(id: &str) -> bool {
    !id.is_empty() && !id.starts_with("entry-") && !id.starts_with("stream-")
}

pub(crate) fn latest_forkable_entry_id(session: &SessionViewSnapshot) -> Option<String> {
    session.entries.iter().rev().find_map(|entry| {
        let message = entry.get("message").unwrap_or(entry);
        let id = entry.get("id")?.as_str()?;
        (is_real_entry_id(id)
            && message["role"] == "assistant"
            && message["stopReason"]
                .as_str()
                .is_some_and(|reason| reason != "toolUse"))
        .then(|| id.to_owned())
    })
}

struct PendingSecretInput {
    entity: Entity<SecretInput>,
    request_id: String,
    seen: bool,
    busy: bool,
    _subscription: Subscription,
}

type ProcessExpansionKey = (String, (usize, usize));
type GroupedTurns = (Vec<Turn>, ToolResults);
type RunbookCardKey = (String, String);
// Entry IDs distinguish cards when a provider reuses tool call IDs in different turns.
type RunbookStepKey = (String, String, usize);

struct GroupedTurnCache {
    // Keeping a Weak prevents address reuse and makes Arc::make_mut change identity
    // even if the store has the only strong reference. It doesn't pin the JSON.
    source: Weak<Vec<Value>>,
    grouped: Arc<GroupedTurns>,
    prepared_base: Arc<Vec<Arc<PreparedTurn>>>,
    generation: u64,
}

#[derive(Clone)]
enum PreparedVisibleItem {
    Single {
        part_idx: usize,
    },
    CodemodeGroup {
        group_key: String,
        part_indices: Vec<usize>,
    },
}

struct PreparedTurn {
    turn: Turn,
    split: Option<SplitTurnOutput>,
    segments: Vec<TurnSegment>,
    visible_groups: Vec<Vec<PreparedVisibleItem>>,
}

impl PreparedTurn {
    fn from_turn(turn: Turn, tool_results: &BTreeMap<String, Value>) -> Self {
        Self::from_turn_with_live(turn, tool_results, false)
    }

    fn from_turn_with_live(
        turn: Turn,
        tool_results: &BTreeMap<String, Value>,
        allow_empty_assistant: bool,
    ) -> Self {
        if turn.summary.is_some()
            || turn.compaction.is_some()
            || (turn.assistants.is_empty() && !allow_empty_assistant)
        {
            return Self {
                turn,
                split: None,
                segments: Vec::new(),
                visible_groups: Vec::new(),
            };
        }
        let split = split_turn(&turn.assistants);
        let segments = build_turn_segments_with_results(split.process.clone(), tool_results);
        let visible_groups = segments
            .iter()
            .map(|segment| {
                if segment.kind != TurnSegmentKind::Visible {
                    return Vec::new();
                }
                let mut out = Vec::new();
                for visible in group_visible_parts(&segment.parts) {
                    match visible {
                        VisibleRenderPart::CodemodeGroup { group_key, items } => {
                            let part_indices = items
                                .iter()
                                .filter_map(|(tp, _)| {
                                    segment
                                        .parts
                                        .iter()
                                        .position(|cand| std::ptr::eq(cand, *tp))
                                })
                                .collect();
                            out.push(PreparedVisibleItem::CodemodeGroup {
                                group_key,
                                part_indices,
                            });
                        }
                        VisibleRenderPart::Part { part_idx, part } => match &part.part {
                            ConversationPart::Text(txt) if !txt.trim().is_empty() => {
                                out.push(PreparedVisibleItem::Single { part_idx });
                            }
                            ConversationPart::Special { .. }
                            | ConversationPart::Image(_)
                            | ConversationPart::Tools(_) => {
                                out.push(PreparedVisibleItem::Single { part_idx });
                            }
                            _ => {}
                        },
                    }
                }
                out
            })
            .collect();
        Self {
            turn,
            split: Some(split),
            segments,
            visible_groups,
        }
    }
}

fn turn_stable_key(turn: &Turn, turn_idx: usize) -> String {
    turn.user
        .as_ref()
        .map(TurnEntry::stable_key)
        .or_else(|| turn.summary.as_ref().map(TurnEntry::stable_key))
        .or_else(|| turn.compaction.as_ref().map(TurnEntry::stable_key))
        .or_else(|| {
            turn.assistants.first().map(|a| {
                if a.timestamp_ms > 0 {
                    format!("asst-ts:{}", a.timestamp_ms)
                } else {
                    a.stable_key()
                }
            })
        })
        .unwrap_or_else(|| format!("idx-{turn_idx}"))
}

/// Stable `MarkdownStreamStore` key for a turn's trailing assistant Markdown block.
/// Keyed by `(turn_key, assistant_idx)` rather than `entry.id` so `streaming_assistant` ->
/// `message_end` (`stream-assistant-N`) -> `entry_appended` (`<uuid>`) never recreates the
/// `TextViewState` entity or replays entrance animations.
fn final_markdown_stream_key(turn_key: &str, assistant_count: usize) -> String {
    format!("final:{turn_key}:{}", assistant_count.saturating_sub(1))
}

/// Stable `MarkdownStreamStore` key for an intermediate visible assistant text block.
fn visible_text_stream_key(turn_key: &str, seg_idx: usize, part_idx: usize) -> String {
    format!("mid:{turn_key}:{seg_idx}:{part_idx}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MessageListRowKind {
    ShowEarlier {
        hidden_count: usize,
        batch: usize,
    },
    TurnCompaction {
        turn_idx: usize,
    },
    TurnSummary {
        turn_idx: usize,
    },
    TurnUser {
        turn_idx: usize,
    },
    TurnProcessSegment {
        turn_idx: usize,
        seg_idx: usize,
    },
    TurnVisibleItem {
        turn_idx: usize,
        seg_idx: usize,
        visible_idx: usize,
    },
    TurnFinalMarkdown {
        turn_idx: usize,
    },
    TurnAssistantError {
        turn_idx: usize,
    },
    TurnAssistantAborted {
        turn_idx: usize,
    },
    TurnAssistantSteered {
        turn_idx: usize,
    },
    TurnAssistantFooter {
        turn_idx: usize,
    },
    Outbox {
        outbox_idx: usize,
    },
    OutboxWorking {
        started_ms: u64,
    },
    Compacting,
    BranchSummarizing,
}

/// Minimum TTFT window before mounting the `"工作中"` waiting row (`@story:motion-first-turn`).
/// When the first token or a process block arrives before `300ms`, the waiting row is skipped.
const WORKING_WAIT_GATE_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkingWaitGateState {
    /// Inside the `< 300ms` TTFT window with no content yet; waiting row stays unmounted.
    Pending { started_ms: u64 },
    /// Waited `>= 300ms` with no arrived content; waiting row is mounted and stays mounted.
    Shown,
    /// First token or process block arrived `< 300ms`; waiting row permanently skipped for this turn.
    Skipped,
}

fn advance_working_wait_gate(
    current: Option<WorkingWaitGateState>,
    started_ms: u64,
    now_ms: u64,
    has_arrived_content: bool,
) -> WorkingWaitGateState {
    match current {
        Some(WorkingWaitGateState::Shown) => WorkingWaitGateState::Shown,
        Some(WorkingWaitGateState::Skipped) => WorkingWaitGateState::Skipped,
        Some(WorkingWaitGateState::Pending { started_ms: prev }) => {
            let origin = prev.min(started_ms);
            if has_arrived_content {
                WorkingWaitGateState::Skipped
            } else if now_ms.saturating_sub(origin) >= WORKING_WAIT_GATE_MS {
                WorkingWaitGateState::Shown
            } else {
                WorkingWaitGateState::Pending { started_ms: origin }
            }
        }
        None => {
            if has_arrived_content {
                WorkingWaitGateState::Skipped
            } else if now_ms.saturating_sub(started_ms) >= WORKING_WAIT_GATE_MS {
                WorkingWaitGateState::Shown
            } else {
                WorkingWaitGateState::Pending { started_ms }
            }
        }
    }
}

fn next_live_second_delay_ms(started_ms: Option<u64>, now_ms: u64) -> u64 {
    let Some(start) = started_ms else {
        return 1000;
    };
    let elapsed = now_ms.saturating_sub(start);
    let rem = 1000 - (elapsed % 1000);
    rem.clamp(16, 1000) + 12
}

#[derive(Clone)]
struct MessageListRow {
    key: String,
    height_sig: u64,
    kind: MessageListRowKind,
    top_gap: Pixels,
    bottom_pad: Pixels,
    turn_idx: Option<usize>,
    /// `(alpha, is_primary_located_row, continue_bar_upward)`
    locate_bar: Option<(f32, bool, bool)>,
}

struct VirtualRenderContext {
    session: Arc<SessionViewSnapshot>,
    prepared: Arc<PreparedSessionData>,
    rows: Vec<MessageListRow>,
    outbox_items: Vec<OutboxItem>,
    live_turn_idx: Option<usize>,
    active_locate: Option<(usize, String, String, f32)>,
    mono_family: SharedString,
    markdown_style: TextViewStyle,
    reduce_motion: bool,
    running_light_allowed: bool,
    transparency_enabled: bool,
    scale_factor: f32,
    viewport_w: f32,
    palette: DesktopPalette,
    reveal_dy: Pixels,
    reveal_op: f32,
    entity: Entity<MessageListView>,
}

fn sync_virtual_list_state(
    list_state: &ListState,
    last_session_id: &mut Option<String>,
    last_fingerprints: &mut Vec<(String, u64)>,
    session_id: &str,
    rows: &[MessageListRow],
) -> bool {
    let next_fingerprints: Vec<(String, u64)> = rows
        .iter()
        .map(|row| (row.key.clone(), row.height_sig))
        .collect();
    let session_changed = last_session_id.as_deref() != Some(session_id);
    if session_changed || last_fingerprints.is_empty() || next_fingerprints.is_empty() {
        list_state.reset(next_fingerprints.len());
        *last_session_id = Some(session_id.to_owned());
        *last_fingerprints = next_fingerprints;
        return session_changed;
    }

    let old = last_fingerprints.as_slice();
    let new = next_fingerprints.as_slice();
    if old.len() == new.len() && old.iter().zip(new.iter()).all(|(a, b)| a.0 == b.0) {
        let mut idx = 0;
        while idx < new.len() {
            if old[idx].1 != new[idx].1 {
                let start = idx;
                while idx < new.len() && old[idx].1 != new[idx].1 {
                    idx += 1;
                }
                list_state.remeasure_items(start..idx);
            } else {
                idx += 1;
            }
        }
        *last_fingerprints = next_fingerprints;
        return false;
    }

    let min_len = old.len().min(new.len());
    let mut prefix = 0;
    while prefix < min_len && old[prefix].0 == new[prefix].0 {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < min_len - prefix
        && old[old.len() - 1 - suffix].0 == new[new.len() - 1 - suffix].0
    {
        suffix += 1;
    }

    let old_mid_end = old.len() - suffix;
    let new_mid_end = new.len() - suffix;
    list_state.splice(prefix..old_mid_end, new_mid_end - prefix);

    // Remeasure any surviving prefix/suffix rows whose content/expansion signature changed.
    let mut idx = 0;
    while idx < prefix {
        if old[idx].1 != new[idx].1 {
            let start = idx;
            while idx < prefix && old[idx].1 != new[idx].1 {
                idx += 1;
            }
            list_state.remeasure_items(start..idx);
        } else {
            idx += 1;
        }
    }
    let mut s = 0;
    while s < suffix {
        let old_i = old_mid_end + s;
        let new_i = new_mid_end + s;
        if old[old_i].1 != new[new_i].1 {
            let start = new_i;
            while s < suffix && old[old_mid_end + s].1 != new[new_mid_end + s].1 {
                s += 1;
            }
            list_state.remeasure_items(start..(new_mid_end + s));
        } else {
            s += 1;
        }
    }

    *last_fingerprints = next_fingerprints;
    false
}

struct PreparedSessionData {
    turns: Vec<Arc<PreparedTurn>>,
    tool_results: Arc<ToolResults>,
    messages_generation: u64,
}

struct PreparedSessionCache {
    session_id: String,
    revision: u64,
    running: bool,
    messages_generation: u64,
    data: Arc<PreparedSessionData>,
}

impl GroupedTurnCache {
    #[cfg_attr(not(test), allow(dead_code))]
    fn for_messages(cache: &mut Option<Self>, messages: &Arc<Vec<Value>>) -> Arc<GroupedTurns> {
        let mut dummy_gen = cache.as_ref().map_or(0, |c| c.generation);
        let (grouped, _, _) = Self::sync_messages(cache, &mut dummy_gen, messages);
        grouped
    }

    fn sync_messages(
        cache: &mut Option<Self>,
        next_gen: &mut u64,
        messages: &Arc<Vec<Value>>,
    ) -> (Arc<GroupedTurns>, Arc<Vec<Arc<PreparedTurn>>>, u64) {
        if let Some(cached) = cache
            && std::ptr::eq(cached.source.as_ptr(), Arc::as_ptr(messages))
        {
            return (
                Arc::clone(&cached.grouped),
                Arc::clone(&cached.prepared_base),
                cached.generation,
            );
        }
        let grouped = Arc::new(group_turns_and_results(messages));
        let (turns, tool_results) = grouped.as_ref();
        let prepared_base = Arc::new(
            turns
                .iter()
                .cloned()
                .map(|turn| Arc::new(PreparedTurn::from_turn(turn, tool_results.by_call_id())))
                .collect(),
        );
        *next_gen = next_gen.wrapping_add(1).max(1);
        let generation = *next_gen;
        *cache = Some(Self {
            source: Arc::downgrade(messages),
            grouped: Arc::clone(&grouped),
            prepared_base: Arc::clone(&prepared_base),
            generation,
        });
        (grouped, prepared_base, generation)
    }
}

fn prepare_session_turns(
    grouped_cache: &mut Option<GroupedTurnCache>,
    next_messages_gen: &mut u64,
    prepared_cache: &mut Option<PreparedSessionCache>,
    session: &SessionViewSnapshot,
) -> Arc<PreparedSessionData> {
    let source_entries = if !session.entries.is_empty() {
        &session.entries
    } else {
        &session.messages
    };
    let (grouped, prepared_base, messages_gen) =
        GroupedTurnCache::sync_messages(grouped_cache, next_messages_gen, source_entries);

    if let Some(cached) = prepared_cache
        && cached.session_id == session.id
        && cached.revision == session.revision
        && cached.running == session.running
        && cached.messages_generation == messages_gen
    {
        return Arc::clone(&cached.data);
    }

    let (_, base_tool_results) = grouped.as_ref();
    let mut prepared_turns: Vec<Arc<PreparedTurn>> = prepared_base.as_ref().clone();

    if session.running
        && let Some(ref streaming) = session.streaming_assistant
    {
        let stream_entry = TurnEntry::from_json(streaming, source_entries.len());
        if stream_entry.role == "assistant" {
            let stream_id = streaming
                .get("id")
                .or_else(|| streaming.get("message").and_then(|m| m.get("id")))
                .and_then(Value::as_str);
            let mut updated_last = false;
            if let Some(last_arc) = prepared_turns.last()
                && last_arc.turn.summary.is_none()
                && last_arc.turn.compaction.is_none()
            {
                let mut tail_turn = last_arc.turn.clone();
                if let Some(sid_str) = stream_id
                    && let Some(last_asst) = tail_turn.assistants.last_mut()
                    && last_asst.id.as_deref() == Some(sid_str)
                {
                    *last_asst = stream_entry.clone();
                } else {
                    tail_turn.assistants.push(stream_entry.clone());
                }
                *prepared_turns.last_mut().expect("non-empty turns") = Arc::new(
                    PreparedTurn::from_turn(tail_turn, base_tool_results.by_call_id()),
                );
                updated_last = true;
            }
            if !updated_last {
                let tail_turn = Turn {
                    user: None,
                    assistants: vec![stream_entry],
                    summary: None,
                    compaction: None,
                };
                prepared_turns.push(Arc::new(PreparedTurn::from_turn(
                    tail_turn,
                    base_tool_results.by_call_id(),
                )));
            }
        }
    } else if session.running {
        // 高延迟提供商首包到达前，服务端已写入用户消息并置 `running = true`，但尚未下发
        // `streaming_assistant`。此处立刻为当前活跃轮次准备首段 `process-start` 占位，
        // 确保桌面端同步显示「工作中 1s」与扫光状态，无需等到首 token 返回。
        if let Some(live_idx) = active_prepared_turn_index(&prepared_turns, true) {
            if prepared_turns[live_idx].split.is_none() {
                let tail_turn = prepared_turns[live_idx].turn.clone();
                prepared_turns[live_idx] = Arc::new(PreparedTurn::from_turn_with_live(
                    tail_turn,
                    base_tool_results.by_call_id(),
                    true,
                ));
            }
        } else {
            let tail_turn = Turn {
                user: None,
                assistants: Vec::new(),
                summary: None,
                compaction: None,
            };
            prepared_turns.push(Arc::new(PreparedTurn::from_turn_with_live(
                tail_turn,
                base_tool_results.by_call_id(),
                true,
            )));
        }
    }

    let data = Arc::new(PreparedSessionData {
        turns: prepared_turns,
        tool_results: Arc::new(base_tool_results.clone()),
        messages_generation: messages_gen,
    });
    *prepared_cache = Some(PreparedSessionCache {
        session_id: session.id.clone(),
        revision: session.revision,
        running: session.running,
        messages_generation: messages_gen,
        data: Arc::clone(&data),
    });
    data
}

fn active_prepared_turn_index(turns: &[Arc<PreparedTurn>], running: bool) -> Option<usize> {
    if !running || turns.is_empty() {
        return None;
    }
    let mut idx = turns.len();
    while idx > 0 {
        idx -= 1;
        if turns[idx].turn.summary.is_none() && turns[idx].turn.compaction.is_none() {
            return Some(idx);
        }
    }
    None
}

pub struct MessageListView {
    client: ClientHandle,
    session_id: Option<String>,
    last_observed_revision: u64,
    last_observed_leaf_id: Option<String>,
    list_state: ListState,
    last_list_session_id: Option<String>,
    last_row_fingerprints: Vec<(String, u64)>,
    smooth_scroll: SmoothWheelController,
    auto_follow_bottom: bool,
    action_in_flight: bool,
    visible_turn_limit: usize,
    segment_expansion_overrides: BTreeMap<ProcessExpansionKey, bool>,
    expanded_thinking: BTreeSet<String>,
    expanded_compactions: BTreeSet<String>,
    expanded_summaries: BTreeSet<String>,
    branch_summarizing_sessions: BTreeSet<String>,
    expanded_error_details: BTreeSet<String>,
    tool_card_expansion: BTreeMap<String, bool>,
    expanded_tool_groups: BTreeSet<String>,
    tool_group_focus_handles: BTreeMap<String, gpui::FocusHandle>,
    expanded_tool_raw: BTreeSet<String>,
    expanded_special_details: BTreeSet<(String, String)>,
    codemode_selected_index: BTreeMap<String, usize>,
    codemode_pinned_groups: BTreeSet<String>,
    codemode_expanded_source: BTreeSet<String>,
    codemode_expanded_nested: BTreeSet<(String, String)>,
    codemode_page_slides: BTreeMap<String, motion::PageSlide>,
    codemode_last_totals: BTreeMap<String, usize>,
    exported_runbooks: BTreeMap<RunbookCardKey, cst_client::tool_presenter::RunbookDeliveryView>,
    runbook_confirming_order: Vec<RunbookStepKey>,
    runbook_pending_steps: BTreeSet<RunbookStepKey>,
    runbook_expanded_outputs: BTreeMap<RunbookStepKey, bool>,
    runbook_play_focuses: BTreeMap<RunbookStepKey, gpui::FocusHandle>,
    hovered_warnings: BTreeSet<String>,
    secret_inputs: BTreeMap<String, PendingSecretInput>,
    markdown_store: MarkdownStreamStore,
    copy_tracker: CopyFeedbackTracker,
    turn_started_instants: BTreeMap<String, Instant>,
    entrance_seeded_session_id: Option<String>,
    pending_first_turn_session_id: Option<String>,
    known_user_keys: BTreeSet<String>,
    animated_outbox_ids: BTreeSet<String>,
    active_working_enter_key: Option<(String, String)>,
    working_wait_gate: Option<(String, Option<String>, WorkingWaitGateState)>,
    attachment_cache: BTreeMap<String, Arc<Image>>,
    attachment_loading: BTreeSet<String>,
    attachment_generation: u64,
    grouped_turn_cache: Option<GroupedTurnCache>,
    next_messages_generation: u64,
    prepared_session_cache: Option<PreparedSessionCache>,
    revealed_session_id: Option<String>,
    suppress_immediate_reveal: bool,
    content_reveal: motion::SurfaceReveal,
    inline_edit: Option<InlineBubbleEdit>,
    bubble_morph_turn: Option<String>,
    bubble_morph_tick: u64,
    locate_highlight: Option<LocateHighlightState>,
    locate_clear_task: Option<Task<()>>,
    live_elapsed_timer_task: Option<Task<()>>,
}

impl EventEmitter<MessageListEvent> for MessageListView {}

impl MessageListView {
    pub fn new(client: ClientHandle) -> Self {
        Self {
            client,
            session_id: None,
            last_observed_revision: 0,
            last_observed_leaf_id: None,
            list_state: ListState::new(0, ListAlignment::Top, px(640.0)),
            last_list_session_id: None,
            last_row_fingerprints: Vec::new(),
            smooth_scroll: SmoothWheelController::new(),
            auto_follow_bottom: true,
            action_in_flight: false,
            visible_turn_limit: DEFAULT_VISIBLE_TURN_WINDOW,
            segment_expansion_overrides: BTreeMap::new(),
            expanded_thinking: BTreeSet::new(),
            expanded_compactions: BTreeSet::new(),
            expanded_summaries: BTreeSet::new(),
            branch_summarizing_sessions: BTreeSet::new(),
            expanded_error_details: BTreeSet::new(),
            tool_card_expansion: BTreeMap::new(),
            expanded_tool_groups: BTreeSet::new(),
            tool_group_focus_handles: BTreeMap::new(),
            expanded_tool_raw: BTreeSet::new(),
            expanded_special_details: BTreeSet::new(),
            codemode_selected_index: BTreeMap::new(),
            codemode_pinned_groups: BTreeSet::new(),
            codemode_expanded_source: BTreeSet::new(),
            codemode_expanded_nested: BTreeSet::new(),
            codemode_page_slides: BTreeMap::new(),
            codemode_last_totals: BTreeMap::new(),
            exported_runbooks: BTreeMap::new(),
            runbook_confirming_order: Vec::new(),
            runbook_pending_steps: BTreeSet::new(),
            runbook_expanded_outputs: BTreeMap::new(),
            runbook_play_focuses: BTreeMap::new(),
            hovered_warnings: BTreeSet::new(),
            secret_inputs: BTreeMap::new(),
            markdown_store: MarkdownStreamStore::default(),
            copy_tracker: CopyFeedbackTracker::default(),
            turn_started_instants: BTreeMap::new(),
            entrance_seeded_session_id: None,
            pending_first_turn_session_id: None,
            known_user_keys: BTreeSet::new(),
            animated_outbox_ids: BTreeSet::new(),
            active_working_enter_key: None,
            working_wait_gate: None,
            attachment_cache: BTreeMap::new(),
            attachment_loading: BTreeSet::new(),
            attachment_generation: 0,
            grouped_turn_cache: None,
            next_messages_generation: 0,
            prepared_session_cache: None,
            revealed_session_id: None,
            suppress_immediate_reveal: false,
            content_reveal: motion::SurfaceReveal::default(),
            inline_edit: None,
            bubble_morph_turn: None,
            bubble_morph_tick: 0,
            locate_highlight: None,
            locate_clear_task: None,
            live_elapsed_timer_task: None,
        }
    }

    /// Scrolls to `entry_id` inside `session_id` and highlights it briefly (`1.3s` hold + `500ms` fade).
    pub fn locate_entry(
        &mut self,
        session_id: String,
        entry_id: String,
        query: String,
        cx: &mut Context<Self>,
    ) {
        self.smooth_scroll.cancel();
        self.pause_auto_follow_for_scroll();
        self.locate_clear_task = None;
        self.locate_highlight = Some(LocateHighlightState {
            session_id,
            entry_id,
            query,
            started_at: None,
            scroll_applied: false,
        });
        cx.notify();
    }

    pub fn active_locate_entry_id(&self) -> Option<&str> {
        self.locate_highlight.as_ref().map(|h| h.entry_id.as_str())
    }

    pub fn dismiss_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(edit) = self.finish_inline_edit_without_retry() {
            if let Some(prior) = edit.prior_focus {
                prior.focus(window, cx);
            } else {
                window.blur(cx);
            }
            cx.notify();
            return true;
        }
        false
    }

    fn finish_inline_edit_without_retry(&mut self) -> Option<InlineBubbleEdit> {
        let edit = self.inline_edit.take()?;
        self.auto_follow_bottom |= edit.resume_auto_follow;
        self.bubble_morph_turn = Some(edit.turn_key.clone());
        self.bubble_morph_tick = self.bubble_morph_tick.wrapping_add(1);
        Some(edit)
    }

    fn pause_auto_follow_for_scroll(&mut self) {
        self.auto_follow_bottom = false;
        if let Some(edit) = &mut self.inline_edit {
            edit.resume_auto_follow = false;
        }
    }

    pub fn dismiss_runbook_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(key) = self.runbook_confirming_order.pop() else {
            return false;
        };
        if let Some(fh) = self.runbook_play_focuses.get(&key) {
            window.focus(fh, cx);
        }
        cx.notify();
        true
    }

    pub fn inline_edit_textarea(&self) -> Option<Entity<TextareaState>> {
        self.inline_edit.as_ref().map(|e| e.textarea.clone())
    }

    fn set_process_segment_expanded(
        &mut self,
        key: &ProcessExpansionKey,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        self.auto_follow_bottom = false;
        let prev = self
            .segment_expansion_overrides
            .insert(key.clone(), expanded);
        if prev != Some(expanded) {
            cx.notify();
        }
    }

    pub fn set_branch_summarizing_sessions(
        &mut self,
        sessions: &BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        if self.branch_summarizing_sessions == *sessions {
            return;
        }
        let active_now = self
            .session_id
            .as_deref()
            .is_some_and(|sid| sessions.contains(sid));
        let active_before = self
            .session_id
            .as_deref()
            .is_some_and(|sid| self.branch_summarizing_sessions.contains(sid));
        self.branch_summarizing_sessions = sessions.clone();
        if active_now && !active_before {
            self.auto_follow_bottom = true;
        }
        cx.notify();
    }

    pub fn set_session_id(&mut self, next_id: Option<String>, cx: &mut Context<Self>) {
        if self.session_id == next_id {
            return;
        }
        let was_in_session = self.session_id.is_some();
        self.session_id = next_id;
        self.revealed_session_id = None;
        self.inline_edit = None;
        self.bubble_morph_turn = None;
        // Switching Session A -> Session B always plays the local message-surface reveal;
        // entering from Home/other routes lets the route transition lead if data is already cached,
        // while async loads still glide in once settled.
        self.suppress_immediate_reveal = !was_in_session;
        self.content_reveal.clear();
        self.last_observed_revision = 0;
        self.last_observed_leaf_id = None;
        let keep_locate = self
            .locate_highlight
            .as_ref()
            .is_some_and(|h| self.session_id.as_deref() == Some(h.session_id.as_str()));
        if !keep_locate {
            self.locate_highlight = None;
            self.locate_clear_task = None;
        }
        self.smooth_scroll.cancel();
        self.auto_follow_bottom = !keep_locate;
        self.visible_turn_limit = DEFAULT_VISIBLE_TURN_WINDOW;
        self.segment_expansion_overrides.clear();
        self.expanded_thinking.clear();
        self.expanded_compactions.clear();
        self.expanded_summaries.clear();
        self.expanded_error_details.clear();
        self.tool_card_expansion.clear();
        self.expanded_tool_groups.clear();
        self.tool_group_focus_handles.clear();
        self.expanded_tool_raw.clear();
        self.expanded_special_details.clear();
        self.codemode_selected_index.clear();
        self.codemode_pinned_groups.clear();
        self.codemode_expanded_source.clear();
        self.codemode_expanded_nested.clear();
        self.codemode_page_slides.clear();
        self.codemode_last_totals.clear();
        self.exported_runbooks.clear();
        self.runbook_confirming_order.clear();
        self.runbook_pending_steps.clear();
        self.runbook_expanded_outputs.clear();
        self.runbook_play_focuses.clear();
        self.hovered_warnings.clear();
        self.retain_seen_secret_inputs(false, cx);
        self.copy_tracker = CopyFeedbackTracker::default();
        self.entrance_seeded_session_id = None;
        if self.pending_first_turn_session_id.as_deref() != self.session_id.as_deref() {
            self.pending_first_turn_session_id = None;
        }
        self.known_user_keys.clear();
        self.animated_outbox_ids.clear();
        self.active_working_enter_key = None;
        self.working_wait_gate = None;
        self.markdown_store.clear();
        self.turn_started_instants.clear();
        self.live_elapsed_timer_task = None;
        self.grouped_turn_cache = None;
        self.prepared_session_cache = None;
        self.attachment_cache.clear();
        self.attachment_loading.clear();
        self.attachment_generation = self.attachment_generation.wrapping_add(1);
        self.last_list_session_id = None;
        self.last_row_fingerprints.clear();
        self.list_state.reset(0);
        if !keep_locate {
            self.list_state.scroll_to_end();
        }
        cx.notify();
    }

    /// Marks `session_id` as newly created from the Home welcome screen so its first user turn
    /// always plays the `motion-first-turn` bubble + actions + `"工作中"` entrance once.
    pub fn mark_first_turn_session(&mut self, session_id: String) {
        self.pending_first_turn_session_id = Some(session_id);
    }

    pub fn secret_input_for_call(&self, call_id: &str) -> Option<&Entity<SecretInput>> {
        self.secret_inputs.get(call_id).map(|input| &input.entity)
    }

    pub fn zeroize_secret_inputs(&mut self, cx: &mut Context<Self>) {
        self.retain_seen_secret_inputs(false, cx);
    }

    fn retain_active_secret_inputs(
        &mut self,
        session: &SessionViewSnapshot,
        tool_results: &ToolResults,
        cx: &mut Context<Self>,
    ) {
        self.secret_inputs.retain(|call_id, input| {
            let has_result = tool_results.by_call_id().contains_key(call_id);
            let still_active = find_pending_bitlocker_request(
                session.bitlocker.as_ref(),
                call_id,
                None,
                has_result,
            )
            .is_some_and(|pending| pending.request_id == input.request_id);
            if still_active {
                true
            } else {
                input.entity.update(cx, |secret, cx| secret.clear(cx));
                false
            }
        });
    }

    fn retain_seen_secret_inputs(&mut self, retain_seen: bool, cx: &mut Context<Self>) {
        self.secret_inputs.retain(|_, input| {
            if retain_seen && std::mem::take(&mut input.seen) {
                true
            } else {
                input.entity.update(cx, |secret, cx| secret.clear(cx));
                false
            }
        });
    }

    fn render_password_input(
        &mut self,
        session_id: &str,
        call_id: &str,
        pending: &PendingBitLockerPrompt,
        cx: &mut Context<Self>,
    ) -> Entity<SecretInput> {
        if let Some(input) = self.secret_inputs.get_mut(call_id)
            && input.request_id == pending.request_id
        {
            input.seen = true;
            return input.entity.clone();
        }
        if let Some(previous) = self.secret_inputs.remove(call_id) {
            previous.entity.update(cx, |secret, cx| secret.clear(cx));
        }

        let id = format!("bitlocker-pwd-input-{call_id}");
        let entity = cx.new(move |cx| SecretInput::with_accessibility_id(id, cx));
        let call_key = call_id.to_owned();
        let session_id = session_id.to_owned();
        let prompt = pending.clone();
        let subscription = cx.subscribe(&entity, move |this, input, event, cx| {
            let Some(state) = this.secret_inputs.get_mut(&call_key) else {
                return;
            };
            if state.entity != input || state.busy || prompt.is_expired() {
                return;
            }
            let payload = match event {
                SecretInputEvent::SubmitRequested => {
                    if !input.read(cx).is_complete() {
                        input.update(cx, |secret, cx| {
                            secret.set_error_message(Some("请输入八组六位数字恢复密码。"), cx);
                        });
                        return;
                    }
                    Some(input.update(cx, |secret, _cx| secret.snapshot_zeroizing_payload()))
                }
                SecretInputEvent::CancelRequested => {
                    input.update(cx, |secret, cx| secret.clear(cx));
                    None
                }
            };
            state.busy = true;
            input.update(cx, |secret, cx| secret.set_disabled(true, cx));

            let client = this.client.clone();
            let session_id = session_id.clone();
            let prompt = prompt.clone();
            let call_key = call_key.clone();
            let input_id = input.entity_id();
            cx.spawn(async move |weak, cx| {
                let res = if let Some((buf, len)) = payload {
                    client
                        .respond_bitlocker_password(session_id, prompt.request_id.clone(), buf, len)
                        .await
                } else {
                    client
                        .cancel_bitlocker_request(session_id, prompt.request_id.clone())
                        .await
                };
                let _ = weak.update(cx, |this, cx| {
                    let Some(state) = this.secret_inputs.get_mut(&call_key) else {
                        return;
                    };
                    if state.entity.entity_id() != input_id {
                        return;
                    }
                    if prompt.is_expired() {
                        state.busy = false;
                        state.entity.update(cx, |secret, cx| {
                            secret.clear(cx);
                            secret.set_disabled(true, cx);
                        });
                        return;
                    }
                    let invalid_message = match &res {
                        Err(ClientError::BadRequest { code, message })
                            if code == "invalid_bitlocker_input" =>
                        {
                            Some(message.as_str())
                        }
                        _ => None,
                    };
                    state.busy = res.is_ok();
                    state.entity.update(cx, |secret, cx| {
                        if let Some(message) = invalid_message {
                            secret.set_error_message(Some(message.to_owned()), cx);
                        } else {
                            secret.clear(cx);
                        }
                        secret.set_disabled(state.busy, cx);
                    });
                    if invalid_message.is_none()
                        && let Err(err) = res
                    {
                        cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                    }
                });
            })
            .detach();
        });
        self.secret_inputs.insert(
            call_id.to_owned(),
            PendingSecretInput {
                entity: entity.clone(),
                request_id: pending.request_id.clone(),
                seen: true,
                busy: false,
                _subscription: subscription,
            },
        );
        entity
    }

    pub fn is_auto_following(&self) -> bool {
        self.auto_follow_bottom
    }

    pub fn is_action_in_flight(&self) -> bool {
        self.action_in_flight
    }

    pub fn scroll_to_bottom_and_follow(&mut self, cx: &mut Context<Self>) {
        self.smooth_scroll.cancel();
        self.auto_follow_bottom = true;
        self.list_state.scroll_to_end();
        cx.notify();
    }

    pub fn smooth_scroll_to_bottom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.scroll_to_bottom_and_follow(cx);
            return;
        }
        let animating = self
            .smooth_scroll
            .animate_list_to_bottom(&self.list_state, window, cx);
        if !animating {
            self.scroll_to_bottom_and_follow(cx);
            return;
        }
        cx.notify();
    }

    pub fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.smooth_scroll.cancel();
        self.pause_auto_follow_for_scroll();
        self.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
        cx.notify();
    }

    fn handle_smooth_wheel_event(&mut self, event: SmoothWheelEvent, cx: &mut Context<Self>) {
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("scroll_wheel");
        if event.delta_down_px < -1.0 {
            let was_following = self.auto_follow_bottom;
            if event.target_top_px < event.current_top_px || event.current_top_px > 0.0 {
                self.pause_auto_follow_for_scroll();
            } else {
                self.auto_follow_bottom = false;
            }
            if was_following {
                cx.notify();
            }
        } else if event.delta_down_px > 1.0
            && !event.animating
            && event.current_top_px + 28.0 >= event.max_scroll_px
            && !self.auto_follow_bottom
        {
            self.auto_follow_bottom = true;
            cx.notify();
        }
    }

    fn handle_smooth_wheel_settle(&mut self, settle: SmoothWheelSettle, cx: &mut Context<Self>) {
        if settle.last_delta_down_px > 1.0
            && settle.max_scroll_px > 0.5
            && settle.settled_top_px + 28.0 >= settle.max_scroll_px
            && !self.auto_follow_bottom
        {
            self.auto_follow_bottom = true;
            cx.notify();
        }
    }

    fn ensure_attachment_loaded(
        &mut self,
        session_id: &str,
        attachment_id: &str,
        mime_type: &str,
        cx: &mut Context<Self>,
    ) {
        let cache_key = format!("{session_id}:{attachment_id}");
        if self.attachment_cache.contains_key(&cache_key)
            || self.attachment_loading.contains(&cache_key)
        {
            return;
        }
        self.attachment_loading.insert(cache_key.clone());
        let client = self.client.clone();
        let sid = session_id.to_owned();
        let aid = attachment_id.to_owned();
        let mime = mime_type.to_owned();
        let generation = self.attachment_generation;
        cx.spawn(async move |weak, cx| {
            let res = client.get_session_attachment_bytes(sid, aid).await;
            let _ = weak.update(cx, |this, cx| {
                if generation != this.attachment_generation {
                    return;
                }
                this.attachment_loading.remove(&cache_key);
                if let Ok(bytes) = res {
                    let img_arc = gpui_image_from_bytes(&mime, bytes);
                    this.attachment_cache.insert(cache_key, img_arc);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn resolve_image_part(
        &mut self,
        session_id: &str,
        part: &ImageContentPart,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Image>> {
        if let Some(ref b64) = part.data_base64
            && !b64.is_empty()
        {
            let cache_key = inline_image_key(&part.mime_type, b64);
            if let Some(existing) = self.attachment_cache.get(&cache_key) {
                return Some(Arc::clone(existing));
            }
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
                let decoded = gpui_image_from_bytes(&part.mime_type, bytes);
                self.attachment_cache
                    .insert(cache_key, Arc::clone(&decoded));
                return Some(decoded);
            }
        }
        if let Some(ref aid) = part.attachment_id
            && !aid.is_empty()
        {
            let cache_key = format!("{session_id}:{aid}");
            if let Some(existing) = self.attachment_cache.get(&cache_key) {
                return Some(Arc::clone(existing));
            }
            self.ensure_attachment_loaded(session_id, aid, &part.mime_type, cx);
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn start_inline_edit(
        &mut self,
        session_id: String,
        turn_key: String,
        user_entry_id: String,
        user_text: String,
        user_images: Vec<ImageContentPart>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.action_in_flight || !is_real_entry_id(&user_entry_id) {
            return;
        }
        let resume_auto_follow = self.auto_follow_bottom
            || self
                .inline_edit
                .as_ref()
                .is_some_and(|edit| edit.resume_auto_follow);
        self.auto_follow_bottom = false;
        let prior_focus = window.focused(cx);
        let initial = user_text.clone();
        let end_pos = gpui_kit::base::input::Position::new(
            initial.bytes().filter(|byte| *byte == b'\n').count() as u32,
            initial.rsplit('\n').next().unwrap_or("").chars().count() as u32,
        );
        let textarea = cx.new(|cx| {
            let mut st = TextareaState::new(window, cx)
                .soft_wrap(true)
                .auto_grow(1, 512);
            st.set_value(initial, window, cx);
            st
        });
        textarea.update(cx, |st, cx| {
            st.set_cursor_position(end_pos, window, cx);
        });
        let mut last_live_text = user_text.clone();
        let sub_turn_key = turn_key.clone();
        let sub = cx.observe(&textarea, move |this, ta, cx| {
            let current = ta.read(cx).value();
            if current.as_ref() != last_live_text.as_str() {
                last_live_text = current.to_string();
                if let Some(ed) = this.inline_edit.as_mut()
                    && ed.turn_key == sub_turn_key
                {
                    ed.edit_rev = ed.edit_rev.wrapping_add(1);
                }
                this.bubble_morph_turn = Some(sub_turn_key.clone());
                this.bubble_morph_tick = this.bubble_morph_tick.wrapping_add(1);
                cx.notify();
            }
        });
        self.bubble_morph_turn = Some(turn_key.clone());
        self.bubble_morph_tick = self.bubble_morph_tick.wrapping_add(1);
        self.inline_edit = Some(InlineBubbleEdit {
            session_id,
            turn_key,
            user_entry_id,
            original_text: user_text,
            user_images,
            textarea,
            prior_focus,
            resume_auto_follow,
            edit_rev: 0,
            _subscription: sub,
        });
        cx.notify();
    }

    fn submit_inline_edit(&mut self, cx: &mut Context<Self>) {
        if self.action_in_flight {
            return;
        }
        let Some(edit) = self.inline_edit.as_ref() else {
            return;
        };
        let edited_text = edit.textarea.read(cx).value().to_string();
        let edited_trimmed = edited_text.trim();
        if edited_trimmed.is_empty() && edit.user_images.is_empty() {
            return;
        }
        if edited_trimmed == edit.original_text.trim() {
            self.finish_inline_edit_without_retry();
            cx.notify();
            return;
        }
        let edited_payload = edited_trimmed.to_owned();
        let edit = self.inline_edit.take().expect("checked inline_edit");
        self.bubble_morph_turn = None;
        self.retry_user_turn(
            edit.session_id,
            edit.user_entry_id,
            edited_payload,
            edit.user_images,
            cx,
        );
    }

    fn retry_user_turn(
        &mut self,
        session_id: String,
        user_entry_id: String,
        user_text: String,
        user_images: Vec<ImageContentPart>,
        cx: &mut Context<Self>,
    ) {
        if self.action_in_flight
            || !is_real_entry_id(&user_entry_id)
            || (user_text.trim().is_empty() && user_images.is_empty())
        {
            return;
        }
        self.action_in_flight = true;
        cx.notify();

        let active_provider = resolve_session_active_provider(&self.client, &session_id);
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let images = match load_turn_images_into_pool(&client, &session_id, &user_images).await
            {
                Ok(images) => images,
                Err(err) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.finish_action_error(&session_id, err, cx)
                    });
                    return;
                }
            };
            let nav_res = client
                .navigate_session_tree(session_id.clone(), user_entry_id, false, None)
                .await;
            match nav_res {
                Err(err) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.finish_action_error(&session_id, err, cx);
                    });
                    return;
                }
                Ok(ref val) if val.get("cancelled").and_then(Value::as_bool) == Some(true) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.action_in_flight = false;
                        cx.notify();
                    });
                    return;
                }
                Ok(_) => {}
            }

            let _ = client.reload_session(session_id.clone()).await;
            let payload = ComposerDraft {
                cursor_char_offset: user_text.chars().count(),
                text: user_text,
                images,
                ..ComposerDraft::default()
            };
            let submit_res = client
                .submit_direct_payload(session_id.clone(), payload)
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.action_in_flight = false;
                if this.session_id.as_deref() != Some(&session_id) {
                    cx.notify();
                    return;
                }
                this.scroll_to_bottom_and_follow(cx);
                match submit_res {
                    Ok(_) => {}
                    Err(ClientError::CredentialsRequired { .. }) => {
                        cx.emit(MessageListEvent::MissingCredentials {
                            provider: active_provider,
                        });
                    }
                    Err(err) => {
                        cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_action_error(&mut self, session_id: &str, err: ClientError, cx: &mut Context<Self>) {
        self.action_in_flight = false;
        if self.session_id.as_deref() == Some(session_id) {
            cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
        }
        cx.notify();
    }

    fn record_copied(&mut self, id: SharedString, notice: &'static str, cx: &mut Context<Self>) {
        self.copy_tracker
            .mark_copied(id, |v| &mut v.copy_tracker, cx);
        cx.emit(MessageListEvent::TopNotice(notice.into()));
    }

    fn markdown_code_copied_callback(
        entity: &Entity<Self>,
    ) -> super::markdown_view::CodeCopiedCallback {
        let weak = entity.downgrade();
        Arc::new(move |cx| {
            if let Some(ent) = weak.upgrade() {
                ent.update(cx, |_, cx| {
                    cx.emit(MessageListEvent::TopNotice("已复制代码内容".into()));
                });
            }
        })
    }

    pub(super) fn fork_from_entry(
        &mut self,
        session_id: String,
        entry_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.action_in_flight || !is_real_entry_id(&entry_id) {
            return;
        }
        self.action_in_flight = true;
        cx.notify();

        let visit = self.attachment_generation;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.fork_session(session_id.clone(), entry_id).await;
            let _ = client.refresh_globals().await;
            let _ = weak.update(cx, |this, cx| {
                this.action_in_flight = false;
                if this.session_id.as_deref() != Some(&session_id)
                    || this.attachment_generation != visit
                {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(new_sid) => {
                        if !new_sid.is_empty() {
                            cx.emit(MessageListEvent::SwitchToSession(new_sid));
                            cx.emit(MessageListEvent::TopNotice("已从当前节点分支新会话".into()));
                        }
                    }
                    Err(err) => {
                        cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_user_bubble(
        &mut self,
        session_id: &str,
        session_running: bool,
        turn_key: &str,
        user_entry: &TurnEntry,
        locate_inline: Option<(&str, f32)>,
        viewport_w: f32,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let text = cst_client::conversation::format_skill_user_message(&extract_message_text(
            &user_entry.raw,
        ));
        let images = extract_user_images(&user_entry.raw);

        let editing_textarea = (!session_running)
            .then(|| {
                self.inline_edit.as_ref().and_then(|ed| {
                    (ed.session_id == session_id && ed.turn_key == turn_key)
                        .then(|| ed.textarea.clone())
                })
            })
            .flatten();

        let img_row_with_count = (!images.is_empty())
            .then(|| {
                let resolved: Vec<(usize, LightboxQueueEntry)> = images
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, part)| {
                        let img_arc = self.resolve_image_part(session_id, part, cx)?;
                        Some((
                            idx,
                            LightboxQueueEntry {
                                title: SharedString::from(format!("用户消息附图 {}", idx + 1)),
                                dimensions: None,
                                image: img_arc,
                                env_context: part.env_context.clone(),
                            },
                        ))
                    })
                    .collect();
                let resolved_count = resolved.len();
                if resolved_count == 0 {
                    return None;
                }
                let queue_entries: Arc<Vec<LightboxQueueEntry>> =
                    Arc::new(resolved.iter().map(|(_, e)| e.clone()).collect());
                let mut img_row = div().flex().flex_wrap().gap(space::INLINE);
                for (q_idx, (idx, entry)) in resolved.into_iter().enumerate() {
                    let ent_open = entity.clone();
                    let img_arc = Arc::clone(&entry.image);
                    let img_open = Arc::clone(&entry.image);
                    let env_ctx = entry.env_context.clone();
                    let has_env = env_ctx.is_some();
                    let title_open = entry.title.clone();
                    let ro_queue = (queue_entries.len() > 1).then(|| LightboxReadOnlyQueue {
                        entries: Arc::clone(&queue_entries),
                        index: q_idx,
                    });
                    let user_img_id = SharedString::from(format!("user-msg-img-{turn_key}-{idx}"));
                    let img_a11y_label = if queue_entries.len() > 1 {
                        format!("预览用户消息附图（{}/{}）", q_idx + 1, queue_entries.len())
                    } else {
                        "预览用户消息附图".to_owned()
                    };
                    img_row = img_row.child(
                        div()
                            .id(user_img_id.clone())
                            .test_support()
                            .a11y_button(user_img_id, img_a11y_label)
                            .relative()
                            .w(px(USER_BUBBLE_IMG_W))
                            .h(px(USER_BUBBLE_IMG_H))
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(if has_env {
                                palette.accent_ink
                            } else {
                                palette.border_subtle
                            })
                            .overflow_hidden()
                            .on_click(move |_, w, cx| {
                                let prior = w.focused(cx);
                                let target = LightboxImageTarget {
                                    title: title_open.clone(),
                                    dimensions: None,
                                    image: Arc::clone(&img_open),
                                    prior_focus: prior,
                                    env_context: env_ctx.clone(),
                                    draft_image_handle: None,
                                    readonly_queue: ro_queue.clone(),
                                };
                                ent_open.update(cx, |_, cx| {
                                    cx.emit(MessageListEvent::OpenLightbox(target));
                                });
                            })
                            .child(
                                img(ImageSource::Image(img_arc))
                                    .size_full()
                                    .rounded(radius::CONTROL)
                                    .object_fit(ObjectFit::Cover),
                            )
                            .children(has_env.then(|| render_env_corner_badge(palette))),
                    );
                }
                Some((img_row, resolved_count))
            })
            .flatten();
        let rendered_image_count = img_row_with_count.as_ref().map_or(0, |(_, count)| *count);
        let img_row_opt = img_row_with_count.map(|(row, _)| row);

        #[derive(Clone, Copy, Default)]
        struct UserBubbleLayoutCache {
            was_editing: bool,
            last_row_w: f32,
            resting_w: f32,
            resting_h: f32,
            edit_text_hash: u64,
            edit_content_w_bits: u32,
            edit_text_h_override: Option<f32>,
        }

        let bubble_cache = window.use_keyed_state(
            SharedString::from(format!("user-bubble-morph-{turn_key}")),
            cx,
            |_, _| UserBubbleLayoutCache::default(),
        );
        let scale_factor = window.scale_factor();
        let is_editing = editing_textarea.is_some();
        let edit_focus_t = motion::animated_state_progress(
            SharedString::from(format!("user-bubble-edit-focus-{turn_key}")),
            is_editing,
            window,
            cx,
        );

        let available_row_w = if viewport_w > 1.0 {
            (viewport_w - f32::from(space::GROUP) * 2.0)
                .clamp(120.0, f32::from(layout::CENTER_COLUMN_MAX_WIDTH))
        } else {
            f32::from(layout::CENTER_COLUMN_MAX_WIDTH)
        };
        let row_w_rounded = available_row_w.round();

        let live_edit_text = editing_textarea
            .as_ref()
            .map(|ta| ta.read(cx).value().to_string());
        let active_text = live_edit_text.as_deref().unwrap_or(text.as_str());
        let metrics = measure_user_bubble_layout(
            active_text,
            rendered_image_count,
            is_editing,
            available_row_w,
            window,
            cx,
        );
        let live_text_hash = {
            let mut h = DefaultHasher::new();
            active_text.hash(&mut h);
            h.finish()
        };
        let content_w_bits = metrics.content_w.to_bits();

        let snap = *bubble_cache.read(cx);
        let row_width_changed =
            snap.last_row_w > 1.0 && (snap.last_row_w - row_w_rounded).abs() > 0.5;
        if snap.last_row_w != row_w_rounded {
            bubble_cache.update(cx, |s, _| {
                s.last_row_w = row_w_rounded;
                if row_width_changed {
                    s.resting_w = 0.0;
                    s.resting_h = 0.0;
                    s.edit_text_h_override = None;
                }
            });
        }

        let effective_target_w = if !is_editing && !row_width_changed && snap.resting_w > 1.0 {
            snap.resting_w
        } else {
            metrics.target_w
        };
        let effective_target_h = if is_editing {
            if let Some(override_h) = snap.edit_text_h_override
                && snap.edit_text_hash == live_text_hash
                && snap.edit_content_w_bits == content_w_bits
            {
                let inner_h = if metrics.images_h > 0.0 {
                    metrics.images_h + USER_BUBBLE_GAP + override_h
                } else {
                    override_h
                };
                (inner_h + USER_BUBBLE_V_CHROME)
                    .max(
                        f32::from(scale::BODY.line_height)
                            + USER_BUBBLE_TEXT_OPTICAL_PB
                            + USER_BUBBLE_V_CHROME,
                    )
                    .ceil()
            } else {
                metrics.target_h
            }
        } else if !row_width_changed && snap.resting_h > 1.0 {
            snap.resting_h
        } else {
            metrics.target_h
        };

        // Align with Model Picker `.t-resize`: `300ms ease_out` CSS-spec interruptible transitions
        // for edit-mode enter/typing/exit; snap immediately on window resize or at idle rest.
        let should_instant = row_width_changed || (!is_editing && !snap.was_editing);
        let resize_policy = if should_instant {
            Transition::new(Duration::ZERO)
        } else {
            Transition::new(motion::RESIZE).ease(motion::ease_out())
        };
        let w_mv = transition_with_status(
            SharedString::from(format!("user-bubble-resize-w-{turn_key}")),
            effective_target_w,
            resize_policy.clone(),
            window,
            cx,
        );
        let h_mv = transition_with_status(
            SharedString::from(format!("user-bubble-resize-h-{turn_key}")),
            effective_target_h,
            resize_policy,
            window,
            cx,
        );
        let morph_active = matches!(w_mv.status, MotionStatus::Running | MotionStatus::Delayed)
            || matches!(h_mv.status, MotionStatus::Running | MotionStatus::Delayed);
        let anim_w = motion::snap_device_px(w_mv.value, scale_factor);
        let anim_h = motion::snap_device_px(h_mv.value, scale_factor);

        if is_editing {
            if !snap.was_editing {
                bubble_cache.update(cx, |s, _| s.was_editing = true);
            }
        } else if snap.was_editing && !morph_active {
            bubble_cache.update(cx, |s, _| {
                s.was_editing = false;
                s.edit_text_h_override = None;
            });
        }
        if morph_active {
            self.bubble_morph_turn = Some(turn_key.to_owned());
            self.bubble_morph_tick = self.bubble_morph_tick.wrapping_add(1);
        } else if self.bubble_morph_turn.as_deref() == Some(turn_key) {
            self.bubble_morph_turn = None;
        }

        if let Some(edit_textarea) = editing_textarea {
            let live_text = live_edit_text.unwrap_or_default();
            let inner_box_w = (metrics.target_w - 2.0).max(1.0);
            let min_bubble_w = USER_BUBBLE_MIN_CONTENT_W + USER_BUBBLE_H_CHROME;
            let min_bubble_h = f32::from(scale::BODY.line_height)
                + USER_BUBBLE_TEXT_OPTICAL_PB
                + USER_BUBBLE_V_CHROME;

            let ent_submit_key = entity.clone();
            let ent_cancel_key = entity.clone();
            let ta_for_ime = edit_textarea.clone();
            let ta_for_esc = edit_textarea.clone();
            let ta_for_up = edit_textarea.clone();
            let ta_for_down = edit_textarea.clone();
            let cache_edit_prepaint = bubble_cache.clone();
            let predicted_text_slot_h = metrics.text_slot_h;

            let edit_border = motion::lerp_hsla(
                gpui::transparent_black(),
                palette.border_focus,
                edit_focus_t,
            );
            // Top-right anchored bubble (`items_end` + `justify_start`): right edge stays pinned
            // while editing width changes, line 1 stays locked at top `12px` with zero vertical jump,
            // and `overflow_hidden` cleanly clips height transitions without triggering Textarea scroll.
            let mut edit_bubble = div()
                .id(SharedString::from(format!(
                    "user-inline-edit-bubble-{turn_key}"
                )))
                .test_support()
                .w(px(anim_w.max(min_bubble_w)))
                .h(px(anim_h.max(min_bubble_h)))
                .max_w(px(metrics.max_bubble_w))
                .rounded(radius::ROW)
                .border_1()
                .border_color(edit_border)
                .shadow(palette.inline_edit_shadows(edit_focus_t))
                .bg(palette.bg_surface)
                .overflow_hidden()
                .py(space::COMPONENT)
                .flex()
                .flex_col()
                .items_end()
                .justify_start()
                .gap(space::INLINE)
                .capture_action(move |_: &gpui_kit::component::input::MoveUp, window, cx| {
                    if crate::shell::input_nav::handle_textarea_vertical_boundary(
                        &ta_for_up, false, window, cx,
                    ) {
                        cx.stop_propagation();
                    }
                })
                .capture_action(
                    move |_: &gpui_kit::component::input::MoveDown, window, cx| {
                        if crate::shell::input_nav::handle_textarea_vertical_boundary(
                            &ta_for_down,
                            true,
                            window,
                            cx,
                        ) {
                            cx.stop_propagation();
                        }
                    },
                )
                .capture_action(move |action: &Enter, window, cx| {
                    if !ta_for_ime.read(cx).focus_handle(cx).is_focused(window) {
                        return;
                    }
                    if ta_for_ime.update(cx, |st, cx| st.marked_text_range(window, cx).is_some()) {
                        cx.stop_propagation();
                        return;
                    }
                    if action.shift && !action.secondary {
                        return;
                    }
                    cx.stop_propagation();
                    ent_submit_key.update(cx, |this, cx| this.submit_inline_edit(cx));
                })
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if event.keystroke.modifiers == gpui::Modifiers::default()
                        && event.keystroke.key == "escape"
                        && !event.is_held
                        && ta_for_esc
                            .update(cx, |st, cx| st.marked_text_range(window, cx).is_none())
                    {
                        cx.stop_propagation();
                        ent_cancel_key.update(cx, |this, cx| {
                            let _ = this.dismiss_inline_edit(window, cx);
                        });
                    }
                });

            if let Some(img_row) = img_row_opt {
                edit_bubble = edit_bubble.child(
                    div()
                        .self_start()
                        .flex_shrink_0()
                        .px(space::SECTION)
                        .max_w(px(inner_box_w))
                        .child(img_row),
                );
            }

            edit_bubble = edit_bubble.child(
                div()
                    .flex_shrink_0()
                    .w(px(inner_box_w))
                    .px(px(12.0))
                    .pb(space::MICRO)
                    .min_h(scale::BODY.line_height + space::MICRO)
                    .on_prepaint(move |bounds, window, cx| {
                        let actual_h = f32::from(bounds.size.height);
                        if actual_h <= 1.0 {
                            return;
                        }
                        let cur = *cache_edit_prepaint.read(cx);
                        let baseline = if cur.edit_text_hash == live_text_hash
                            && cur.edit_content_w_bits == content_w_bits
                        {
                            cur.edit_text_h_override.unwrap_or(predicted_text_slot_h)
                        } else {
                            predicted_text_slot_h
                        };
                        if (actual_h - baseline).abs() > 2.0 {
                            let next_override = if (actual_h - predicted_text_slot_h).abs() <= 2.0 {
                                None
                            } else {
                                Some(actual_h)
                            };
                            cache_edit_prepaint.update(cx, |s, _| {
                                s.edit_text_hash = live_text_hash;
                                s.edit_content_w_bits = content_w_bits;
                                s.edit_text_h_override = next_override;
                            });
                            window.request_animation_frame();
                        }
                    })
                    .child(
                        Textarea::new(&edit_textarea)
                            .accessibility_id(SharedString::from(format!(
                                "user-inline-edit-input-{turn_key}"
                            )))
                            .aria_label("编辑用户消息")
                            .xsmall()
                            .appearance(false)
                            .bordered(false)
                            .p_0()
                            .w_full()
                            .text_size(scale::BODY.font_size)
                            .line_height(scale::BODY.line_height),
                    ),
            );

            let ent_cancel_btn = entity.clone();
            let ent_submit_btn = entity.clone();
            let submit_disabled =
                self.action_in_flight || (live_text.trim().is_empty() && images.is_empty());

            let edit_actions = div()
                .id(SharedString::from(format!(
                    "user-inline-edit-actions-{turn_key}"
                )))
                .test_support()
                .h(height::INLINE)
                .flex()
                .items_center()
                .justify_end()
                .gap(space::TIGHT)
                .child(icon_action_24(
                    format!("user-inline-edit-cancel-{turn_key}"),
                    "取消编辑",
                    IconName::X,
                    palette.text_secondary,
                    false,
                    palette,
                    window,
                    cx,
                    move |w, cx| {
                        ent_cancel_btn.update(cx, |this, cx| {
                            let _ = this.dismiss_inline_edit(w, cx);
                        });
                    },
                ))
                .child(icon_action_24_tinted(
                    format!("user-inline-edit-submit-{turn_key}"),
                    "确认修改并重新生成",
                    IconName::Check,
                    palette.accent_ink,
                    palette.accent_subtle,
                    submit_disabled,
                    palette,
                    window,
                    cx,
                    move |_, cx| {
                        ent_submit_btn.update(cx, |this, cx| {
                            this.submit_inline_edit(cx);
                        });
                    },
                ));

            return div()
                .id(SharedString::from(format!("turn-user-{turn_key}")))
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .items_end()
                .gap(space::TIGHT)
                .child(edit_bubble)
                .child(edit_actions)
                .into_any_element();
        }

        let cache_view_prepaint = bubble_cache.clone();
        let view_border = motion::lerp_hsla(
            gpui::transparent_black(),
            palette.border_focus,
            edit_focus_t,
        );
        let bubble = if morph_active {
            let inner_box_w = (effective_target_w - 2.0).max(1.0);
            let mut animating_bubble = div()
                .w(px(anim_w.max(48.0)))
                .h(px(anim_h.max(24.0)))
                .max_w(px(metrics.max_bubble_w))
                .rounded(radius::ROW)
                .border_1()
                .border_color(view_border)
                .shadow(palette.inline_edit_shadows(edit_focus_t))
                .bg(palette.bg_surface)
                .overflow_hidden()
                .py(space::COMPONENT)
                .flex()
                .flex_col()
                .items_end()
                .justify_start()
                .gap(space::INLINE);
            if let Some(img_row) = img_row_opt {
                animating_bubble = animating_bubble.child(
                    div()
                        .self_start()
                        .flex_shrink_0()
                        .px(space::SECTION)
                        .max_w(px(inner_box_w))
                        .child(img_row),
                );
            }
            if !text.trim().is_empty() {
                let text_el = if let Some((q, alpha)) = locate_inline {
                    render_located_text(&text, q, alpha, palette.text_primary, palette)
                } else {
                    SharedString::from(text.clone()).into_any_element()
                };
                animating_bubble = animating_bubble.child(
                    apply_scale(div(), scale::BODY)
                        .flex_shrink_0()
                        .w(px(inner_box_w))
                        .px(space::SECTION)
                        .pb(space::MICRO)
                        .text_color(palette.text_primary)
                        .child(text_el),
                );
            }
            animating_bubble
        } else {
            let mut bubble_inner = div()
                .max_w(px(metrics.max_bubble_w))
                .px(space::SECTION)
                .py(space::COMPONENT)
                .flex()
                .flex_col()
                .gap(space::INLINE);

            if let Some(img_row) = img_row_opt {
                bubble_inner = bubble_inner.child(img_row);
            }

            if !text.trim().is_empty() {
                let text_el = if let Some((q, alpha)) = locate_inline {
                    render_located_text(&text, q, alpha, palette.text_primary, palette)
                } else {
                    SharedString::from(text.clone()).into_any_element()
                };
                bubble_inner = bubble_inner.child(
                    apply_scale(div(), scale::BODY)
                        .pb(space::MICRO)
                        .text_color(palette.text_primary)
                        .child(text_el),
                );
            }

            div()
                .max_w(px(metrics.max_bubble_w))
                .rounded(radius::ROW)
                .border_1()
                .border_color(view_border)
                .shadow(palette.inline_edit_shadows(edit_focus_t))
                .bg(palette.bg_surface)
                .flex()
                .flex_col()
                .on_prepaint(move |bounds, _window, cx| {
                    let w = f32::from(bounds.size.width).ceil();
                    let h = f32::from(bounds.size.height).ceil();
                    let snap = *cache_view_prepaint.read(cx);
                    if (w > 1.0 && (snap.resting_w - w).abs() > 0.5)
                        || (h > 1.0 && (snap.resting_h - h).abs() > 0.5)
                    {
                        cache_view_prepaint.update(cx, |s, _| {
                            if w > 1.0 {
                                s.resting_w = w;
                            }
                            if h > 1.0 {
                                s.resting_h = h;
                            }
                        });
                    }
                })
                .child(bubble_inner)
        };

        let copy_id = SharedString::from(format!("user-copy-{turn_key}"));
        let is_copied = self.copy_tracker.is_copied(copy_id.as_ref());
        let text_copy = text.clone();
        let copy_id_click = copy_id.clone();
        let ent_copy = entity.clone();

        let real_user_eid = user_entry
            .id
            .as_deref()
            .filter(|id| is_real_entry_id(id))
            .map(str::to_owned);
        let mutating_disabled = session_running || self.action_in_flight || real_user_eid.is_none();
        let retry_disabled = mutating_disabled || (text.trim().is_empty() && images.is_empty());

        let sid_edit = session_id.to_owned();
        let tk_edit = turn_key.to_owned();
        let eid_edit = real_user_eid.clone().unwrap_or_default();
        let text_edit = text.clone();
        let imgs_edit = images.clone();
        let ent_edit = entity.clone();

        let sid_retry = session_id.to_owned();
        let eid_retry = real_user_eid.unwrap_or_default();
        let text_retry = text;
        let imgs_retry = images;
        let ent_retry = entity.clone();

        // Bottom-right `24×24px` icon-only action bar (`SHcR1` / `b0aK5`)
        let copy_icon_id = SharedString::from(format!("user-copy-btn-{turn_key}"));
        let action_bar = div()
            .id(SharedString::from(format!("user-actions-{turn_key}")))
            .test_support()
            .h(height::INLINE)
            .flex()
            .items_center()
            .justify_end()
            .gap(space::TIGHT)
            .child(icon_action_24_element(
                copy_icon_id.clone(),
                "复制消息",
                motion::animated_copy_icon(
                    copy_icon_id,
                    is_copied,
                    px(14.0),
                    if is_copied {
                        palette.status_success
                    } else {
                        palette.text_secondary
                    },
                    window,
                    cx,
                ),
                false,
                palette,
                window,
                cx,
                move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text_copy.clone()));
                    ent_copy.update(cx, |this, cx| {
                        this.record_copied(copy_id_click.clone(), "已复制消息内容", cx);
                    });
                },
            ))
            .child(icon_action_24(
                format!("user-edit-btn-{turn_key}"),
                "修改消息",
                IconName::Pencil,
                palette.text_secondary,
                mutating_disabled,
                palette,
                window,
                cx,
                move |w, cx| {
                    let s = sid_edit.clone();
                    let tk = tk_edit.clone();
                    let e = eid_edit.clone();
                    let t = text_edit.clone();
                    let im = imgs_edit.clone();
                    ent_edit.update(cx, |this, cx| {
                        this.start_inline_edit(s, tk, e, t, im, w, cx);
                    });
                },
            ))
            .child(icon_action_24(
                format!("user-retry-btn-{turn_key}"),
                "重新生成",
                IconName::RotateCcw,
                palette.text_secondary,
                retry_disabled,
                palette,
                window,
                cx,
                move |_, cx| {
                    let s = sid_retry.clone();
                    let e = eid_retry.clone();
                    let t = text_retry.clone();
                    let im = imgs_retry.clone();
                    ent_retry.update(cx, |this, cx| {
                        this.retry_user_turn(s, e, t, im, cx);
                    });
                },
            ));

        let msg_json = user_entry.raw.get("message").unwrap_or(&user_entry.raw);
        let client_msg_id = msg_json
            .get("clientMessageId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let outbox_linked = client_msg_id
            .as_ref()
            .is_some_and(|cid| self.animated_outbox_ids.contains(cid));
        let is_fresh_user = !self.known_user_keys.contains(turn_key) || outbox_linked;
        let enter_key = if let Some(cid) = client_msg_id.filter(|_| outbox_linked) {
            format!("user:{session_id}:{cid}")
        } else {
            format!("user:{session_id}:{turn_key}")
        };
        let animated_bubble = motion::animate_user_bubble_enter(
            enter_key.clone(),
            div()
                .w_full()
                .flex()
                .justify_end()
                .child(bubble)
                .into_any_element(),
            is_fresh_user,
            window,
            cx,
        );
        let animated_actions = motion::animate_user_actions_enter(
            enter_key,
            div()
                .w_full()
                .flex()
                .justify_end()
                .child(action_bar)
                .into_any_element(),
            is_fresh_user,
            window,
            cx,
        );

        div()
            .id(SharedString::from(format!("turn-user-{turn_key}")))
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .items_end()
            .gap(space::TIGHT)
            .child(animated_bubble)
            .child(animated_actions)
            .into_any_element()
    }

    fn render_outbox_bubble(
        &self,
        session_id: &str,
        item: &OutboxItem,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui_kit::AnyElement {
        let mid = item.client_message_id.clone();
        let in_flight = item.state.is_in_flight();

        let mut bubble = div()
            .max_w(px(USER_BUBBLE_MAX_W))
            .px(space::SECTION)
            .py(space::COMPONENT)
            .rounded(radius::ROW)
            .bg(palette.bg_surface)
            .opacity(if in_flight { 0.76 } else { 1.0 })
            .flex()
            .flex_col()
            .gap(space::INLINE);

        if !item.images.is_empty() {
            let queue_entries: Arc<Vec<LightboxQueueEntry>> = Arc::new(
                item.images
                    .iter()
                    .enumerate()
                    .map(|(idx, handle)| LightboxQueueEntry {
                        title: SharedString::from(format!("待发消息附图 {}", idx + 1)),
                        dimensions: Some(handle.dimensions()),
                        image: gpui_image_from_handle(handle),
                        env_context: handle.env_context(),
                    })
                    .collect(),
            );
            let mut row = div().flex().flex_wrap().gap(space::INLINE);
            for (idx, entry) in queue_entries.iter().enumerate() {
                let gpui_img = Arc::clone(&entry.image);
                let ent_open = entity.clone();
                let img_open = Arc::clone(&entry.image);
                let dims = entry.dimensions;
                let env_ctx = entry.env_context.clone();
                let has_env = env_ctx.is_some();
                let title_open = entry.title.clone();
                let ro_queue = (queue_entries.len() > 1).then(|| LightboxReadOnlyQueue {
                    entries: Arc::clone(&queue_entries),
                    index: idx,
                });
                let ob_img_id = SharedString::from(format!("outbox-img-{mid}-{idx}"));
                row = row.child(
                    div()
                        .id(ob_img_id.clone())
                        .test_support()
                        .a11y_button(ob_img_id, "预览待发消息附图")
                        .relative()
                        .w(px(USER_BUBBLE_IMG_W))
                        .h(px(USER_BUBBLE_IMG_H))
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(if has_env {
                            palette.accent_ink
                        } else {
                            palette.border_subtle
                        })
                        .overflow_hidden()
                        .on_click(move |_, w, cx| {
                            let prior = w.focused(cx);
                            ent_open.update(cx, |_, cx| {
                                cx.emit(MessageListEvent::OpenLightbox(LightboxImageTarget {
                                    title: title_open.clone(),
                                    dimensions: dims,
                                    image: Arc::clone(&img_open),
                                    prior_focus: prior,
                                    env_context: env_ctx.clone(),
                                    draft_image_handle: None,
                                    readonly_queue: ro_queue.clone(),
                                }));
                            });
                        })
                        .child(
                            img(ImageSource::Image(gpui_img))
                                .size_full()
                                .rounded(radius::CONTROL)
                                .object_fit(ObjectFit::Cover),
                        )
                        .children(has_env.then(|| render_env_corner_badge(palette))),
                );
            }
            bubble = bubble.child(row);
        }

        if !item.text.trim().is_empty() {
            bubble = bubble.child(
                apply_scale(div(), scale::BODY)
                    .pb(space::MICRO)
                    .text_color(palette.text_primary)
                    .child(SharedString::from(item.text.clone())),
            );
        }

        let (can_retry, can_reconcile, can_edit, is_warning, status_note): (
            bool,
            bool,
            bool,
            bool,
            Option<String>,
        ) = match &item.state {
            OutboxItemState::PausedStorageFull { message } => (
                true,
                false,
                true,
                false,
                (!message.trim().is_empty()).then(|| message.clone()),
            ),
            OutboxItemState::Failed { message, .. } => (
                true,
                false,
                true,
                false,
                Some(if message.trim().is_empty() {
                    "发送失败，可重试或修改后重发。".to_owned()
                } else {
                    message.clone()
                }),
            ),
            OutboxItemState::Uncertain { message } => (
                false,
                true,
                false,
                true,
                Some(if message.trim().is_empty() {
                    "发送结果待确认，请核对会话后再操作。".to_owned()
                } else {
                    message.clone()
                }),
            ),
            OutboxItemState::Recovered => {
                (false, false, true, false, Some("已取回，待恢复".to_owned()))
            }
            OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending => {
                (false, false, false, false, None)
            }
        };
        let needs_local_intervention = can_retry || can_reconcile || can_edit;

        let bubble_row = if needs_local_intervention {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(space::INLINE)
                .child(
                    Icon::new(if is_warning {
                        IconName::TriangleAlert
                    } else {
                        IconName::CircleAlert
                    })
                    .size(px(16.0))
                    .text_color(if is_warning {
                        palette.status_warning
                    } else {
                        palette.status_danger
                    }),
                )
                .child(bubble)
        } else {
            div().flex().items_center().justify_end().child(bubble)
        };

        let mut outer = div()
            .id(SharedString::from(format!("outbox-bubble-{mid}")))
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .items_end()
            .gap(space::TIGHT)
            .child(bubble_row);

        if let Some(note) = status_note {
            outer = outer.child(
                apply_scale(div(), scale::CAPTION)
                    .max_w(px(USER_BUBBLE_MAX_W))
                    .text_color(if is_warning {
                        palette.status_warning
                    } else if matches!(item.state, OutboxItemState::Recovered) {
                        palette.text_secondary
                    } else {
                        palette.status_danger
                    })
                    .child(SharedString::from(note)),
            );
        }
        if needs_local_intervention {
            let copy_id = SharedString::from(format!("outbox-copy-{mid}"));
            let is_copied = self.copy_tracker.is_copied(copy_id.as_ref());
            let copy_id_click = copy_id.clone();
            let text_copy = item.text.clone();
            let ent_copy = entity.clone();

            let sid_retry = session_id.to_owned();
            let mid_retry = mid.clone();
            let ent_retry = entity.clone();

            let ent_reconcile = entity.clone();

            let sid_edit = session_id.to_owned();
            let mid_edit = mid.clone();
            let ent_edit = entity.clone();

            let sid_rm = session_id.to_owned();
            let mid_rm = mid.clone();
            let ent_rm = entity.clone();

            let copy_icon_id = SharedString::from(format!("outbox-copy-btn-{mid}"));
            let mut actions = div()
                .id(SharedString::from(format!("outbox-actions-{mid}")))
                .test_support()
                .h(height::INLINE)
                .flex()
                .items_center()
                .justify_end()
                .gap(space::TIGHT)
                .child(icon_action_24_element(
                    copy_icon_id.clone(),
                    "复制消息",
                    motion::animated_copy_icon(
                        copy_icon_id,
                        is_copied,
                        icon::SM,
                        if is_copied {
                            palette.status_success
                        } else {
                            palette.text_secondary
                        },
                        window,
                        cx,
                    ),
                    false,
                    palette,
                    window,
                    cx,
                    move |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text_copy.clone()));
                        ent_copy.update(cx, |this, cx| {
                            this.record_copied(copy_id_click.clone(), "已复制消息内容", cx);
                        });
                    },
                ));
            if can_edit {
                actions = actions.child(icon_action_24(
                    format!("outbox-edit-{mid}"),
                    "修改消息",
                    IconName::Pencil,
                    palette.text_secondary,
                    false,
                    palette,
                    window,
                    cx,
                    move |_, cx| {
                        let s = sid_edit.clone();
                        let m = mid_edit.clone();
                        ent_edit.update(cx, |_, cx| {
                            cx.emit(MessageListEvent::RequestEditOutboxItem {
                                session_id: s,
                                client_message_id: m,
                            });
                        });
                    },
                ));
            }
            if can_retry {
                actions = actions.child(icon_action_24(
                    format!("outbox-retry-{mid}"),
                    "重试发送",
                    IconName::RotateCcw,
                    palette.text_secondary,
                    false,
                    palette,
                    window,
                    cx,
                    move |_, cx| {
                        let s = sid_retry.clone();
                        let m = mid_retry.clone();
                        ent_retry.update(cx, |this, cx| {
                            let c = this.client.clone();
                            cx.spawn(async move |weak, cx| {
                                if let Err(err) = c.retry_outbox_item(Some(s), m).await {
                                    let _ = weak.update(cx, |_, cx| {
                                        cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                                    });
                                }
                            })
                            .detach();
                        });
                    },
                ));
            }
            if can_reconcile {
                actions = actions.child(icon_action_24(
                    format!("outbox-reconcile-{mid}"),
                    "核对发送结果",
                    IconName::RefreshCw,
                    palette.text_secondary,
                    false,
                    palette,
                    window,
                    cx,
                    move |_, cx| {
                        ent_reconcile.update(cx, |this, cx| {
                            let c = this.client.clone();
                            cx.spawn(async move |weak, cx| {
                                if let Err(err) = c.reconcile_uncertain_outbox().await {
                                    let _ = weak.update(cx, |_, cx| {
                                        cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                                    });
                                }
                            })
                            .detach();
                        });
                    },
                ));
            }
            outer = outer.child(actions.child(icon_action_24(
                format!("outbox-remove-{mid}"),
                "移除",
                IconName::Trash,
                palette.status_danger,
                false,
                palette,
                window,
                cx,
                move |_, cx| {
                    ent_rm.update(cx, |this, cx| {
                        if let Err(err) = this.client.remove_outbox_item(Some(&sid_rm), &mid_rm) {
                            cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                        }
                        cx.notify();
                    });
                },
            )));
        }

        let enter_key = format!("user:{session_id}:{mid}");
        motion::animate_user_bubble_enter(enter_key, outer.into_any_element(), true, window, cx)
    }

    fn normal_tool_view(
        &self,
        call: &ToolCallPart,
        result: &Value,
        revision: u64,
    ) -> Arc<cst_client::ToolCardView> {
        let map = || {
            (
                to_tool_call_input(call),
                ToolResultInput::from_message_json(result),
            )
        };
        if call.name == "runbook" {
            let (input, result) = map();
            return Arc::new(cst_client::map_tool(&input, &result));
        }
        self.client.with_presenter_cache(|cache| {
            if let Some(view) = cache.get_cached_normal(&call.id, revision) {
                return view;
            }
            let (input, result) = map();
            cache.get_or_map_normal(&input, &result, revision)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_normal_tool_row(
        &mut self,
        call: &ToolCallPart,
        tool_result_val: Option<&Value>,
        result_revision: u64,
        live: bool,
        running_light_allowed: bool,
        started_at: Instant,
        mono_family: SharedString,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let has_result = tool_result_val.is_some();
        let is_error = tool_result_val
            .and_then(|v| v.get("isError"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let card_view =
            tool_result_val.map(|result| self.normal_tool_view(call, result, result_revision));

        let duration_ms = tool_result_val
            .and_then(|v| {
                v.get("durationMs").or_else(|| {
                    v.get("details")
                        .and_then(|d| d.get("elapsedMs").or_else(|| d.get("durationMs")))
                })
            })
            .and_then(Value::as_u64);

        let standalone = is_standalone_tool(call, tool_result_val);
        let card_key = format!("tool-card-{}", call.id);
        let is_open = self
            .tool_card_expansion
            .get(&card_key)
            .copied()
            .unwrap_or(standalone);
        let raw_key = format!("tool-raw-{}", call.id);
        let is_raw_open = self.expanded_tool_raw.contains(&raw_key);

        let ent_card = entity.clone();
        let ent_raw = entity.clone();
        let ent_lb = entity.clone();
        let copy_ref = &self.copy_tracker;

        render_normal_tool_card_with_args(
            &call.id,
            &call.name,
            Some(&call.arguments),
            duration_ms,
            has_result,
            is_error,
            live,
            running_light_allowed,
            Some(started_at),
            card_view.as_deref(),
            is_open,
            is_raw_open,
            mono_family,
            palette,
            &|cid| copy_ref.is_copied(cid),
            Rc::new(move |key, _, cx| {
                ent_card.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    let expanded = this.tool_card_expansion.entry(key).or_insert(standalone);
                    *expanded = !*expanded;
                    cx.notify();
                });
            }),
            Rc::new(move |key, _, cx| {
                ent_raw.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    if !this.expanded_tool_raw.remove(&key) {
                        this.expanded_tool_raw.insert(key);
                    }
                    cx.notify();
                });
            }),
            Rc::new(move |target, _, cx| {
                ent_lb.update(cx, |_, cx| {
                    cx.emit(MessageListEvent::OpenLightbox(target));
                });
            }),
            |this, cid, _, cx| {
                let notice = if cid.as_ref().contains("cmd") {
                    "已复制命令"
                } else {
                    "已复制输出内容"
                };
                this.record_copied(cid, notice, cx);
            },
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_special_tool_surface(
        &mut self,
        session: &SessionViewSnapshot,
        entry_id: &str,
        kind: SpecialToolKind,
        call: &ToolCallPart,
        tool_result_val: Option<&Value>,
        deprecated_runbooks: &std::collections::BTreeMap<String, Option<String>>,
        result_revision: u64,
        live: bool,
        running_light_allowed: bool,
        started_at: Instant,
        mono_family: SharedString,
        transparency_enabled: bool,
        scale_factor: f32,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let active_ev = (kind != SpecialToolKind::Runbook || live)
            .then(|| session.active_tools.get(&call.id))
            .flatten();
        let Some(special) = (if tool_result_val.is_none() && (live || active_ev.is_some()) {
            let input = to_tool_call_input_with_live(call, active_ev);
            cst_client::tool_presenter::map_special_tool(&input, None, live).map(Arc::new)
        } else {
            let scope = (session.id.as_str(), entry_id);
            self.client.with_presenter_cache(|cache| {
                if let Some(hit) = cache.get_cached_special(scope, &call.id, result_revision, live)
                {
                    return Some(hit);
                }
                let input = to_tool_call_input_with_live(call, active_ev);
                let parsed_res = tool_result_val.map(ToolResultInput::from_message_json);
                cache.get_or_map_special(scope, &input, parsed_res.as_ref(), result_revision, live)
            })
        }) else {
            return div().into_any_element();
        };

        let pending_bitlocker = (kind == SpecialToolKind::BitLocker)
            .then(|| {
                find_pending_bitlocker_request(
                    session.bitlocker.as_ref(),
                    &call.id,
                    Some(entry_id),
                    tool_result_val.is_some(),
                )
            })
            .flatten();
        let secret_input = pending_bitlocker
            .as_ref()
            .filter(|pending| pending.kind == cst_client::bitlocker::BitLockerRequestKind::Password)
            .map(|pending| self.render_password_input(&session.id, &call.id, pending, cx));

        let details_key = (entry_id.to_owned(), call.id.clone());
        let details_expanded = self.expanded_special_details.contains(&details_key);
        let warning_hovered = self
            .hovered_warnings
            .contains(&format!("web-search-warn-{}", call.id));

        let mut special = special;
        if let SpecialToolView::Runbook {
            planned,
            delivery,
            summary,
            fields,
            runbook_id,
            deprecated,
            deprecated_reason,
            ..
        } = Arc::make_mut(&mut special)
        {
            if delivery.is_none()
                && let Some(local) = self.exported_runbooks.get(&details_key)
            {
                *planned = false;
                *summary = "已生成".to_owned();
                if fields.is_empty() {
                    fields.push(cst_client::tool_presenter::FieldRow {
                        label: "文件路径".into(),
                        value: local.file.clone(),
                    });
                }
                *delivery = Some(local.clone());
            }
            if let Some(reason_opt) = runbook_id
                .as_deref()
                .and_then(|rid| deprecated_runbooks.get(rid))
            {
                *deprecated = true;
                *deprecated_reason = reason_opt.clone();
            }
            if *deprecated {
                self.runbook_confirming_order
                    .retain(|(entry, id, _)| entry != entry_id || id != &call.id);
                self.runbook_play_focuses
                    .retain(|(entry, id, _), _| entry != entry_id || id != &call.id);
            }
        }

        let ent_toggle = entity.clone();
        let ent_hover = entity.clone();
        let ent_runbook = entity.clone();
        let ent_export_runbook = entity.clone();
        let ent_run_step = entity.clone();
        let ent_cancel_run = entity.clone();
        let ent_confirm_step = entity.clone();
        let ent_output_toggle = entity.clone();
        let sid_runbook = session.id.clone();
        let sid_export_runbook = session.id.clone();
        let sid_run_step = session.id.clone();
        let sid_cancel_run = session.id.clone();
        let confirm_entry = entry_id.to_owned();
        let output_entry = entry_id.to_owned();
        let copy_ref = &self.copy_tracker;

        // Project per-step interactive UI state & latest execution record from the authoritative session snapshot.
        let runbook_steps: Vec<crate::tools::runbook_card::RunbookStepUi<'_>> =
            if let SpecialToolView::Runbook {
                commands,
                step_policies,
                runbook_id,
                version,
                deprecated,
                ..
            } = special.as_ref()
            {
                let version_u64 = version.and_then(|v| u64::try_from(v).ok());
                (0..commands.len())
                    .map(|idx| {
                        let policy = step_policies.get(idx);
                        let latest_exec = session
                            .runbook_executions
                            .iter()
                            .filter(|ex| {
                                ex.step_index == idx
                                    && ex.matches_card(
                                        entry_id,
                                        &call.id,
                                        runbook_id.as_deref(),
                                        version_u64,
                                    )
                            })
                            .max_by(|a, b| a.started_at.cmp(&b.started_at));
                        let key = (entry_id.to_owned(), call.id.clone(), idx);
                        let confirming = self.runbook_confirming_order.contains(&key);
                        let pending = self.runbook_pending_steps.contains(&key);
                        let default_expanded = latest_exec.is_some_and(|e| {
                            matches!(e.status.as_str(), "blocked" | "failed" | "timed_out")
                        }) || policy
                            .and_then(|p| p.blocked_reason.as_deref())
                            .is_some_and(|s| !s.is_empty());
                        let output_expanded = self
                            .runbook_expanded_outputs
                            .get(&key)
                            .copied()
                            .unwrap_or(default_expanded);
                        let play_focus = (!deprecated).then(|| {
                            self.runbook_play_focuses
                                .entry(key.clone())
                                .or_insert_with(|| cx.focus_handle().tab_stop(true))
                                .clone()
                        });
                        crate::tools::runbook_card::RunbookStepUi {
                            policy,
                            execution: latest_exec,
                            confirming,
                            pending,
                            output_expanded,
                            play_focus,
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };

        let kbd_focus_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
        let scroll_target = KbdScrollTarget::from(&self.list_state);
        render_special_tool_component(
            SpecialToolDispatchProps {
                session_id: &session.id,
                entry_id,
                call_id: &call.id,
                view: &special,
                pending_bitlocker,
                secret_input,
                runbook_steps: &runbook_steps,
                codemode_images: &[],
                details_expanded,
                warning_hovered,
                transparency_enabled,
                scale_factor,
                running_light_allowed,
                started_at: Some(started_at),
                animate_enter: live,
                export_mode: false,
                kbd_focus_style,
                scroll_handle: Some(scroll_target),
            },
            self.client.clone(),
            mono_family,
            palette,
            &|cid| copy_ref.is_copied(cid),
            Rc::new(move |_, cx| {
                ent_toggle.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    if !this.expanded_special_details.remove(&details_key) {
                        this.expanded_special_details.insert(details_key.clone());
                    }
                    cx.notify();
                });
            }),
            Rc::new(move |key, hovered, _, cx| {
                ent_hover.update(cx, |this, cx| {
                    if hovered {
                        this.hovered_warnings.insert(key);
                    } else {
                        this.hovered_warnings.remove(&key);
                    }
                    cx.notify();
                });
            }),
            Rc::new(move |e_id, c_id, _, cx| {
                let s_id = sid_runbook.clone();
                ent_runbook.update(cx, |this, cx| {
                    let c = this.client.clone();
                    let expected_sid = s_id.clone();
                    cx.spawn(async move |weak, cx| {
                        let res = c.open_session_runbook(s_id, e_id, c_id).await;
                        match res {
                            Ok(val) => {
                                if val.get("launched") == Some(&Value::Bool(false))
                                    && let Some(msg) =
                                        val.get("launchError").and_then(Value::as_str)
                                {
                                    let msg = msg.to_owned();
                                    let _ = weak.update(cx, |this, cx| {
                                        if this.session_id.as_deref() == Some(expected_sid.as_str())
                                        {
                                            cx.emit(MessageListEvent::ErrorMessage(msg));
                                        }
                                    });
                                }
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.session_id.as_deref() == Some(expected_sid.as_str()) {
                                        cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                                    }
                                });
                            }
                        }
                    })
                    .detach();
                });
            }),
            Rc::new(move |e_id, c_id, _, cx| {
                let s_id = sid_export_runbook.clone();
                ent_export_runbook.update(cx, |this, cx| {
                    let c = this.client.clone();
                    let card_key = (e_id.clone(), c_id.clone());
                    let expected_sid = s_id.clone();
                    cx.spawn(async move |weak, cx| {
                        match c.export_session_runbook(s_id, e_id, c_id, true).await {
                            Ok(val) => {
                                if let Some(rb) = val.get("runbook")
                                    && let Some(file) = rb.get("file").and_then(Value::as_str)
                                {
                                    let deliv = cst_client::tool_presenter::RunbookDeliveryView {
                                        name: rb
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or("命令清单.txt")
                                            .to_owned(),
                                        file: file.to_owned(),
                                        level: rb
                                            .get("levelLabel")
                                            .and_then(Value::as_str)
                                            .unwrap_or("安全")
                                            .to_owned(),
                                        count: rb.get("items").and_then(Value::as_i64),
                                    };
                                    let _ = weak.update(cx, |this, cx| {
                                        if this.session_id.as_deref() == Some(expected_sid.as_str())
                                        {
                                            this.exported_runbooks.insert(card_key, deliv);
                                            cx.notify();
                                        }
                                    });
                                }
                                if val.get("launched") == Some(&Value::Bool(false))
                                    && let Some(msg) =
                                        val.get("launchError").and_then(Value::as_str)
                                {
                                    let msg = msg.to_owned();
                                    let _ = weak.update(cx, |this, cx| {
                                        if this.session_id.as_deref() == Some(expected_sid.as_str())
                                        {
                                            cx.emit(MessageListEvent::ErrorMessage(msg));
                                        }
                                    });
                                }
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.session_id.as_deref() == Some(expected_sid.as_str()) {
                                        cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                                    }
                                });
                            }
                        }
                    })
                    .detach();
                });
            }),
            Rc::new(move |e_id, c_id, step_idx, confirmed, _, cx| {
                let s_id = sid_run_step.clone();
                ent_run_step.update(cx, |this, cx| {
                    let key = (e_id.clone(), c_id.clone(), step_idx);
                    if !this.runbook_pending_steps.insert(key.clone()) {
                        return;
                    }
                    cx.notify();
                    let c = this.client.clone();
                    let expected_sid = s_id.clone();
                    cx.spawn(async move |weak, cx| {
                        let result = c
                            .run_session_runbook_step(s_id, e_id, c_id, step_idx, confirmed)
                            .await;
                        match result {
                            Ok(val) => {
                                let is_blocked = val
                                    .get("execution")
                                    .and_then(|e| e.get("status"))
                                    .and_then(Value::as_str)
                                    == Some("blocked");
                                let _ = weak.update(cx, |this, cx| {
                                    if this.session_id.as_deref() != Some(expected_sid.as_str()) {
                                        return;
                                    }
                                    this.runbook_pending_steps.remove(&key);
                                    if is_blocked {
                                        this.runbook_expanded_outputs.insert(key.clone(), true);
                                    }
                                    cx.notify();
                                });
                            }
                            Err(ClientError::Conflict { ref code, .. })
                                if code == "confirmation_required" =>
                            {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.session_id.as_deref() != Some(expected_sid.as_str()) {
                                        return;
                                    }
                                    this.runbook_pending_steps.remove(&key);
                                    this.runbook_play_focuses
                                        .entry(key.clone())
                                        .or_insert_with(|| cx.focus_handle().tab_stop(true));
                                    if !this.runbook_confirming_order.contains(&key) {
                                        this.runbook_confirming_order.push(key.clone());
                                    }
                                    cx.notify();
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.session_id.as_deref() != Some(expected_sid.as_str()) {
                                        return;
                                    }
                                    this.runbook_pending_steps.remove(&key);
                                    cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                                    cx.notify();
                                });
                            }
                        }
                    })
                    .detach();
                });
            }),
            Rc::new(move |run_id, _, cx| {
                let s_id = sid_cancel_run.clone();
                ent_cancel_run.update(cx, |this, cx| {
                    let c = this.client.clone();
                    let expected_sid = s_id.clone();
                    cx.spawn(async move |weak, cx| {
                        if let Err(err) = c.cancel_session_runbook_run(s_id, run_id).await {
                            let _ = weak.update(cx, |this, cx| {
                                if this.session_id.as_deref() == Some(expected_sid.as_str()) {
                                    cx.emit(MessageListEvent::ErrorMessage(err.to_string()));
                                }
                            });
                        }
                    })
                    .detach();
                });
            }),
            Rc::new(move |c_id, step_idx, open, restore_focus, window, cx| {
                ent_confirm_step.update(cx, |this, cx| {
                    let key = (confirm_entry.clone(), c_id, step_idx);
                    let focus_handle = this
                        .runbook_play_focuses
                        .entry(key.clone())
                        .or_insert_with(|| cx.focus_handle().tab_stop(true))
                        .clone();
                    if open {
                        this.runbook_confirming_order.retain(|k| k != &key);
                        this.runbook_confirming_order.push(key);
                        // Arm keyboard Esc immediately even when opened via mouse click.
                        window.focus(&focus_handle, cx);
                    } else {
                        this.runbook_confirming_order.retain(|k| k != &key);
                        if restore_focus {
                            // Restore focus to that step's play button within 1 frame per focus-stack contract.
                            window.focus(&focus_handle, cx);
                        }
                    }
                    cx.notify();
                });
            }),
            Rc::new(move |c_id, step_idx, open, _, cx| {
                ent_output_toggle.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    this.runbook_expanded_outputs
                        .insert((output_entry.clone(), c_id, step_idx), open);
                    cx.notify();
                });
            }),
            |this, cid, _, cx| {
                let notice = if cid.as_ref().contains("bitlocker") || cid.as_ref().contains("key") {
                    "已复制密钥 ID"
                } else if cid.as_ref().starts_with("runbook-cmd-copy-") {
                    "已复制命令"
                } else {
                    "已复制内容"
                };
                this.record_copied(cid, notice, cx);
            },
            |msg, cx| {
                cx.emit(MessageListEvent::ErrorMessage(msg));
            },
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_codemode_group_surface(
        &mut self,
        session: &SessionViewSnapshot,
        group_key: &str,
        items: &[(&TurnPart, &ToolCallPart)],
        tool_results: &BTreeMap<String, Value>,
        result_revision: u64,
        live: bool,
        running_light_allowed: bool,
        mono_family: SharedString,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let total = items.len();
        if total == 0 {
            return div().into_any_element();
        }
        let is_pinned = self.codemode_pinned_groups.contains(group_key);
        let prev_total = self
            .codemode_last_totals
            .insert(group_key.to_owned(), total);
        if let Some(prev) = prev_total
            && total > prev
            && !is_pinned
            && live
        {
            self.codemode_page_slides
                .entry(group_key.to_owned())
                .or_default()
                .start(1.0, cx);
        }
        let (slide_opacity, slide_dx) = self
            .codemode_page_slides
            .get_mut(group_key)
            .map(|slide| slide.sample(window, cx))
            .unwrap_or((1.0, px(0.0)));
        let selected_idx = if is_pinned {
            self.codemode_selected_index
                .get(group_key)
                .copied()
                .unwrap_or(total - 1)
                .min(total - 1)
        } else {
            total - 1
        };
        let (tp, call) = items[selected_idx];
        let item_live = live && tp.is_final_entry;
        let tool_result_val = tool_results.get(&call.id);
        let active_ev = session.active_tools.get(&call.id);
        let Some(special) = (if tool_result_val.is_none() && (item_live || active_ev.is_some()) {
            let input = to_tool_call_input_with_live(call, active_ev);
            cst_client::tool_presenter::map_special_tool(&input, None, item_live).map(Arc::new)
        } else {
            let scope = (session.id.as_str(), tp.entry_key.as_str());
            self.client.with_presenter_cache(|cache| {
                if let Some(hit) =
                    cache.get_cached_special(scope, &call.id, result_revision, item_live)
                {
                    return Some(hit);
                }
                let input = to_tool_call_input_with_live(call, active_ev);
                let parsed_res = tool_result_val.map(ToolResultInput::from_message_json);
                cache.get_or_map_special(
                    scope,
                    &input,
                    parsed_res.as_ref(),
                    result_revision,
                    item_live,
                )
            })
        }) else {
            return div().into_any_element();
        };

        let SpecialToolView::Codemode {
            status,
            title,
            summary,
            raw,
            code,
            line_count,
            calls,
            errors,
            elapsed_ms,
            streaming_code,
            ..
        } = special.as_ref()
        else {
            return div().into_any_element();
        };

        // Resolve inline image blocks from `toolResult.content` via the shared `attachment_cache`.
        let mut resolved_images: Vec<Option<Arc<Image>>> = Vec::new();
        if let Some(res_val) = tool_result_val
            && let Some(arr) = res_val
                .get("message")
                .unwrap_or(res_val)
                .get("content")
                .and_then(Value::as_array)
        {
            for block in arr {
                if block.get("type").and_then(Value::as_str) == Some("image") {
                    let part = ImageContentPart {
                        mime_type: block
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .unwrap_or("image/png")
                            .to_owned(),
                        data_base64: block.get("data").and_then(Value::as_str).map(str::to_owned),
                        attachment_id: block
                            .get("attachmentId")
                            .or_else(|| block.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        env_context: block.get("envContext").cloned(),
                    };
                    resolved_images.push(self.resolve_image_part(&session.id, &part, cx));
                }
            }
        }

        let source_expanded = self.codemode_expanded_source.contains(&call.id);
        let call_id_src = call.id.clone();
        let call_id_nest = call.id.clone();
        let group_key_owned = group_key.to_owned();
        let ent_src = entity.clone();
        let ent_nest = entity.clone();
        let ent_page = entity.clone();
        let ent_img = entity.clone();
        let copy_ref = &self.copy_tracker;

        let card_el = render_codemode_card(
            CodemodeCardProps {
                group_key,
                call_id: &call.id,
                status: *status,
                title,
                summary,
                raw,
                code,
                line_count: *line_count,
                calls,
                errors,
                elapsed_ms: *elapsed_ms,
                streaming_code: *streaming_code,
                images: &resolved_images,
                script_index: selected_idx,
                script_total: total,
                source_expanded,
                expanded_nested: &self.codemode_expanded_nested,
                running_light_allowed,
                slide_opacity,
                slide_dx,
            },
            mono_family,
            palette,
            &|cid| copy_ref.is_copied(cid),
            Rc::new(move |_, cx| {
                ent_src.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    if !this.codemode_expanded_source.remove(&call_id_src) {
                        this.codemode_expanded_source.insert(call_id_src.clone());
                    }
                    cx.notify();
                });
            }),
            Rc::new(move |nested_id, _, cx| {
                let key = (call_id_nest.clone(), nested_id);
                ent_nest.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    if !this.codemode_expanded_nested.remove(&key) {
                        this.codemode_expanded_nested.insert(key);
                    }
                    cx.notify();
                });
            }),
            Rc::new(move |delta, _, cx| {
                let gkey = group_key_owned.clone();
                ent_page.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    let cur = if this.codemode_pinned_groups.contains(&gkey) {
                        this.codemode_selected_index
                            .get(&gkey)
                            .copied()
                            .unwrap_or(total - 1)
                            .min(total - 1)
                    } else {
                        total - 1
                    };
                    let next = (cur as isize + delta).clamp(0, (total - 1) as isize) as usize;
                    if next != cur {
                        this.codemode_page_slides
                            .entry(gkey.clone())
                            .or_default()
                            .start(if next > cur { 1.0 } else { -1.0 }, cx);
                    }
                    this.codemode_selected_index.insert(gkey.clone(), next);
                    if next + 1 == total {
                        this.codemode_pinned_groups.remove(&gkey);
                    } else {
                        this.codemode_pinned_groups.insert(gkey);
                    }
                    cx.notify();
                });
            }),
            Rc::new(move |img_title, img_arc, w, cx| {
                let prior = w.focused(cx);
                ent_img.update(cx, |_, cx| {
                    cx.emit(MessageListEvent::OpenLightbox(LightboxImageTarget {
                        title: img_title,
                        dimensions: None,
                        image: img_arc,
                        prior_focus: prior,
                        env_context: None,
                        draft_image_handle: None,
                        readonly_queue: None,
                    }));
                });
            }),
            |this, cid, _, cx| {
                let notice = if cid.as_ref().contains("src-copy") {
                    "已复制脚本源码"
                } else if cid.as_ref().contains("out-copy") {
                    "已复制脚本输出"
                } else {
                    "已复制返回详情"
                };
                this.record_copied(cid, notice, cx);
            },
            window,
            cx,
        );
        let enter_key = format!("{}:{group_key}", session.id);
        motion::animate_card_enter(enter_key, card_el, live, window, cx)
    }

    fn resolve_turn_effective_error(
        session: &SessionViewSnapshot,
        turn: &Turn,
        split: &SplitTurnOutput,
        is_live_turn: bool,
    ) -> Option<super::turn_segments::AssistantErrorPresentation> {
        if is_live_turn
            && let Some(ref retry) = session.auto_retry
            && split.final_text.trim().is_empty()
        {
            let provider = turn
                .assistants
                .iter()
                .rev()
                .find_map(|entry| entry.provider.as_deref().filter(|s| !s.is_empty()))
                .or(retry.provider.as_deref());
            let raw_err = split
                .assistant_error
                .as_ref()
                .and_then(|err| err.raw_detail.as_deref())
                .unwrap_or(retry.error_message.as_str());
            Some(super::turn_segments::format_assistant_error_with_retry(
                provider,
                raw_err,
                Some(retry),
                now_epoch_ms(),
            ))
        } else {
            split.assistant_error.clone()
        }
    }

    fn resolve_process_segment_sub_label(
        session: &SessionViewSnapshot,
        split: &SplitTurnOutput,
        segment: &TurnSegment,
        seg_idx: usize,
        tool_results: &BTreeMap<String, Value>,
        is_live_turn: bool,
    ) -> Option<Option<String>> {
        let sub_label = process_segment_label(&segment.parts, tool_results, is_live_turn);
        let sub_label = if seg_idx == 0
            && is_live_turn
            && let Some(ref retry) = session.auto_retry
        {
            let badge = retry.progress_badge();
            match sub_label {
                Some(sub) => Some(format!("{sub} · {badge}")),
                None => Some(badge),
            }
        } else {
            sub_label
        };
        if seg_idx > 0 && sub_label.is_none() {
            return None;
        }
        if seg_idx == 0
            && !is_live_turn
            && segment.parts.is_empty()
            && (split.total_duration_ms == 0 || split.assistant_error.is_some())
        {
            return None;
        }
        Some(sub_label)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_virtual_rows(
        &self,
        session: &SessionViewSnapshot,
        turns: &[Arc<PreparedTurn>],
        all_tool_results: &ToolResults,
        messages_generation: u64,
        window_start: usize,
        hidden_earlier_count: usize,
        live_turn_idx: Option<usize>,
        active_locate: Option<&(usize, String, String, f32)>,
        outbox_items: &[OutboxItem],
        optimistic_working_started_ms: Option<u64>,
        show_waiting_row: bool,
    ) -> Vec<MessageListRow> {
        let tool_results = all_tool_results.by_call_id();
        let mut rows = Vec::with_capacity(turns.len().saturating_sub(window_start) * 4 + 4);

        if hidden_earlier_count > 0 {
            let batch = hidden_earlier_count.min(DEFAULT_VISIBLE_TURN_WINDOW);
            rows.push(MessageListRow {
                key: "show-earlier".to_owned(),
                height_sig: hidden_earlier_count as u64,
                kind: MessageListRowKind::ShowEarlier {
                    hidden_count: hidden_earlier_count,
                    batch,
                },
                top_gap: space::GROUP,
                bottom_pad: px(0.0),
                turn_idx: None,
                locate_bar: None,
            });
        }

        for (turn_idx, prepared_turn) in turns.iter().enumerate().skip(window_start) {
            let turn = &prepared_turn.turn;
            let turn_key = turn_stable_key(turn, turn_idx);
            let is_live_turn = live_turn_idx == Some(turn_idx);
            let locate_alpha = active_locate
                .filter(|(t_idx, _, _, _)| *t_idx == turn_idx)
                .map(|(_, _, _, alpha)| *alpha);
            let turn_start_row_idx = rows.len();

            if turn.compaction.is_some() {
                let comp_key = format!("compaction:{turn_key}");
                let is_open = self.expanded_compactions.contains(&comp_key);
                let mut h = DefaultHasher::new();
                messages_generation.hash(&mut h);
                is_open.hash(&mut h);
                rows.push(MessageListRow {
                    key: format!("c:{turn_key}"),
                    height_sig: h.finish(),
                    kind: MessageListRowKind::TurnCompaction { turn_idx },
                    top_gap: space::GROUP,
                    bottom_pad: px(0.0),
                    turn_idx: Some(turn_idx),
                    locate_bar: locate_alpha.map(|a| (a, true, false)),
                });
                continue;
            }

            if turn.summary.is_some() {
                let sum_key = format!("summary:{turn_key}");
                let is_open = self.expanded_summaries.contains(&sum_key);
                let mut h = DefaultHasher::new();
                messages_generation.hash(&mut h);
                is_open.hash(&mut h);
                rows.push(MessageListRow {
                    key: format!("s:{turn_key}"),
                    height_sig: h.finish(),
                    kind: MessageListRowKind::TurnSummary { turn_idx },
                    top_gap: space::GROUP,
                    bottom_pad: px(0.0),
                    turn_idx: Some(turn_idx),
                    locate_bar: locate_alpha.map(|a| (a, true, false)),
                });
                continue;
            }

            let mut pushed_user = false;
            if turn.user.is_some() {
                let active_edit = self
                    .inline_edit
                    .as_ref()
                    .filter(|e| e.session_id == session.id && e.turn_key == turn_key);
                let is_editing = active_edit.is_some();
                let mut h = DefaultHasher::new();
                messages_generation.hash(&mut h);
                is_editing.hash(&mut h);
                if let Some(ed) = active_edit {
                    ed.edit_rev.hash(&mut h);
                }
                if self.bubble_morph_turn.as_deref() == Some(turn_key.as_str()) {
                    self.bubble_morph_tick.hash(&mut h);
                }
                self.attachment_generation.hash(&mut h);
                rows.push(MessageListRow {
                    key: format!("u:{turn_key}"),
                    height_sig: h.finish(),
                    kind: MessageListRowKind::TurnUser { turn_idx },
                    top_gap: space::GROUP,
                    bottom_pad: px(0.0),
                    turn_idx: Some(turn_idx),
                    locate_bar: None,
                });
                pushed_user = true;
            }

            if !turn.assistants.is_empty() || is_live_turn {
                let empty_split;
                let split = match prepared_turn.split.as_ref() {
                    Some(s) => s,
                    None => {
                        empty_split = split_turn(&turn.assistants);
                        &empty_split
                    }
                };
                let segments: &[TurnSegment] = if prepared_turn.split.is_some() {
                    &prepared_turn.segments
                } else {
                    &[]
                };
                let mut pushed_assistant = false;
                let next_asst_gap = |pushed_user: bool, pushed_assistant: &mut bool| {
                    let gap = if !*pushed_assistant {
                        if pushed_user {
                            space::SECTION
                        } else {
                            space::GROUP
                        }
                    } else {
                        space::COMPONENT
                    };
                    *pushed_assistant = true;
                    gap
                };

                for (seg_idx, segment) in segments.iter().enumerate() {
                    match segment.kind {
                        TurnSegmentKind::Process => {
                            let Some(sub_label) = Self::resolve_process_segment_sub_label(
                                session,
                                split,
                                segment,
                                seg_idx,
                                tool_results,
                                is_live_turn,
                            ) else {
                                continue;
                            };
                            if is_live_turn
                                && seg_idx == 0
                                && segment.parts.is_empty()
                                && sub_label.is_none()
                                && !show_waiting_row
                            {
                                continue;
                            }
                            let segment_id = format!("{turn_key}:{}", segment.key);
                            let seg_expanded = segment.expansion_anchor().is_some_and(|anchor| {
                                self.segment_expansion_overrides
                                    .get(&(turn_key.clone(), anchor))
                                    .copied()
                                    .unwrap_or(is_live_turn)
                            });
                            let mut h = DefaultHasher::new();
                            messages_generation.hash(&mut h);
                            is_live_turn.hash(&mut h);
                            seg_expanded.hash(&mut h);
                            motion::collapse_layout_epoch().hash(&mut h);
                            if seg_expanded {
                                for (part_idx, tp) in segment.parts.iter().enumerate() {
                                    match &tp.part {
                                        ConversationPart::Thinking(_) => {
                                            let think_key =
                                                format!("{segment_id}:think:{part_idx}");
                                            self.expanded_thinking
                                                .contains(&think_key)
                                                .hash(&mut h);
                                        }
                                        ConversationPart::Text(txt) => {
                                            txt.len().hash(&mut h);
                                        }
                                        ConversationPart::Tools(calls) => {
                                            if let Some(first) = calls.first() {
                                                let gk = format!("tool-group-{}", first.id);
                                                let g_open =
                                                    self.expanded_tool_groups.contains(&gk);
                                                g_open.hash(&mut h);
                                                if g_open || calls.len() <= 1 {
                                                    for c in calls {
                                                        self.tool_card_expansion
                                                            .get(&format!("tool-card-{}", c.id))
                                                            .hash(&mut h);
                                                        self.expanded_tool_raw
                                                            .contains(&format!("tool-raw-{}", c.id))
                                                            .hash(&mut h);
                                                    }
                                                }
                                            }
                                        }
                                        ConversationPart::Special { call, .. } => {
                                            let dkey = (tp.entry_key.clone(), call.id.clone());
                                            self.expanded_special_details
                                                .contains(&dkey)
                                                .hash(&mut h);
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            let top_gap = next_asst_gap(pushed_user, &mut pushed_assistant);
                            rows.push(MessageListRow {
                                key: format!("p:{turn_key}:{}", segment.key),
                                height_sig: h.finish(),
                                kind: MessageListRowKind::TurnProcessSegment { turn_idx, seg_idx },
                                top_gap,
                                bottom_pad: px(0.0),
                                turn_idx: Some(turn_idx),
                                locate_bar: None,
                            });
                        }
                        TurnSegmentKind::Visible => {
                            let Some(items) = prepared_turn.visible_groups.get(seg_idx) else {
                                continue;
                            };
                            for (visible_idx, item) in items.iter().enumerate() {
                                let mut h = DefaultHasher::new();
                                messages_generation.hash(&mut h);
                                is_live_turn.hash(&mut h);
                                motion::collapse_layout_epoch().hash(&mut h);
                                let row_key = match item {
                                    PreparedVisibleItem::CodemodeGroup {
                                        group_key,
                                        part_indices,
                                    } => {
                                        self.codemode_selected_index.get(group_key).hash(&mut h);
                                        for &p_idx in part_indices {
                                            if let Some(tp) = segment.parts.get(p_idx)
                                                && let ConversationPart::Special { call, .. } =
                                                    &tp.part
                                            {
                                                self.codemode_expanded_source
                                                    .contains(&call.id)
                                                    .hash(&mut h);
                                                self.codemode_expanded_nested
                                                    .range((call.id.clone(), String::new())..)
                                                    .take_while(|(cid, _)| cid == &call.id)
                                                    .count()
                                                    .hash(&mut h);
                                            }
                                        }
                                        format!("vc:{turn_key}:{seg_idx}:{group_key}")
                                    }
                                    PreparedVisibleItem::Single { part_idx } => {
                                        if let Some(tp) = segment.parts.get(*part_idx) {
                                            match &tp.part {
                                                ConversationPart::Text(txt) => {
                                                    txt.len().hash(&mut h);
                                                    let sk = visible_text_stream_key(
                                                        &turn_key, seg_idx, *part_idx,
                                                    );
                                                    self.markdown_store
                                                        .committed_len(&sk)
                                                        .hash(&mut h);
                                                }
                                                ConversationPart::Special { kind, call } => {
                                                    let dkey =
                                                        (tp.entry_key.clone(), call.id.clone());
                                                    self.expanded_special_details
                                                        .contains(&dkey)
                                                        .hash(&mut h);
                                                    if *kind == SpecialToolKind::Runbook {
                                                        self.exported_runbooks
                                                            .contains_key(&dkey)
                                                            .hash(&mut h);
                                                        self.runbook_confirming_order
                                                            .iter()
                                                            .filter(|(e, c, _)| {
                                                                e == &tp.entry_key && c == &call.id
                                                            })
                                                            .count()
                                                            .hash(&mut h);
                                                        for ((e, c, step_i), exp) in
                                                            &self.runbook_expanded_outputs
                                                        {
                                                            if e == &tp.entry_key && c == &call.id {
                                                                step_i.hash(&mut h);
                                                                exp.hash(&mut h);
                                                            }
                                                        }
                                                        session
                                                            .runbook_executions
                                                            .len()
                                                            .hash(&mut h);
                                                    } else if *kind == SpecialToolKind::BitLocker {
                                                        session.bitlocker.is_some().hash(&mut h);
                                                    }
                                                }
                                                ConversationPart::Image(_) => {
                                                    self.attachment_generation.hash(&mut h);
                                                }
                                                ConversationPart::Tools(calls) => {
                                                    for c in calls {
                                                        self.tool_card_expansion
                                                            .get(&format!("tool-card-{}", c.id))
                                                            .hash(&mut h);
                                                        self.expanded_tool_raw
                                                            .contains(&format!("tool-raw-{}", c.id))
                                                            .hash(&mut h);
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                        format!("vs:{turn_key}:{seg_idx}:{part_idx}")
                                    }
                                };
                                let top_gap = next_asst_gap(pushed_user, &mut pushed_assistant);
                                rows.push(MessageListRow {
                                    key: row_key,
                                    height_sig: h.finish(),
                                    kind: MessageListRowKind::TurnVisibleItem {
                                        turn_idx,
                                        seg_idx,
                                        visible_idx,
                                    },
                                    top_gap,
                                    bottom_pad: px(0.0),
                                    turn_idx: Some(turn_idx),
                                    locate_bar: None,
                                });
                            }
                        }
                    }
                }

                if !split.final_text.trim().is_empty() {
                    let mut h = DefaultHasher::new();
                    messages_generation.hash(&mut h);
                    is_live_turn.hash(&mut h);
                    split.final_text.len().hash(&mut h);
                    let sk = final_markdown_stream_key(&turn_key, turn.assistants.len());
                    self.markdown_store.committed_len(&sk).hash(&mut h);
                    let top_gap = next_asst_gap(pushed_user, &mut pushed_assistant);
                    rows.push(MessageListRow {
                        key: format!("f:{turn_key}"),
                        height_sig: h.finish(),
                        kind: MessageListRowKind::TurnFinalMarkdown { turn_idx },
                        top_gap,
                        bottom_pad: px(0.0),
                        turn_idx: Some(turn_idx),
                        locate_bar: None,
                    });
                }

                let effective_error =
                    Self::resolve_turn_effective_error(session, turn, split, is_live_turn);
                if effective_error.is_some() {
                    let det_key = format!("err-detail:{turn_key}");
                    let det_open = self.expanded_error_details.contains(&det_key);
                    let mut h = DefaultHasher::new();
                    messages_generation.hash(&mut h);
                    is_live_turn.hash(&mut h);
                    det_open.hash(&mut h);
                    let top_gap = next_asst_gap(pushed_user, &mut pushed_assistant);
                    rows.push(MessageListRow {
                        key: format!("e:{turn_key}"),
                        height_sig: h.finish(),
                        kind: MessageListRowKind::TurnAssistantError { turn_idx },
                        top_gap,
                        bottom_pad: px(0.0),
                        turn_idx: Some(turn_idx),
                        locate_bar: None,
                    });
                }

                if split.was_aborted {
                    let top_gap = next_asst_gap(pushed_user, &mut pushed_assistant);
                    rows.push(MessageListRow {
                        key: format!("a:{turn_key}"),
                        height_sig: 1,
                        kind: MessageListRowKind::TurnAssistantAborted { turn_idx },
                        top_gap,
                        bottom_pad: px(0.0),
                        turn_idx: Some(turn_idx),
                        locate_bar: None,
                    });
                } else if split.was_steered {
                    let top_gap = next_asst_gap(pushed_user, &mut pushed_assistant);
                    rows.push(MessageListRow {
                        key: format!("st:{turn_key}"),
                        height_sig: 1,
                        kind: MessageListRowKind::TurnAssistantSteered { turn_idx },
                        top_gap,
                        bottom_pad: px(0.0),
                        turn_idx: Some(turn_idx),
                        locate_bar: None,
                    });
                }

                if !is_live_turn {
                    let top_gap = next_asst_gap(pushed_user, &mut pushed_assistant);
                    rows.push(MessageListRow {
                        key: format!("ft:{turn_key}"),
                        height_sig: u64::from(is_live_turn),
                        kind: MessageListRowKind::TurnAssistantFooter { turn_idx },
                        top_gap,
                        bottom_pad: px(0.0),
                        turn_idx: Some(turn_idx),
                        locate_bar: None,
                    });
                }
            }

            if let Some(alpha) = locate_alpha {
                for (offset, row) in rows[turn_start_row_idx..].iter_mut().enumerate() {
                    row.locate_bar = Some((alpha, offset == 0, offset > 0));
                }
            }
        }

        for (outbox_idx, ob_item) in outbox_items.iter().enumerate() {
            let mut h = DefaultHasher::new();
            ob_item.text.len().hash(&mut h);
            ob_item.images.len().hash(&mut h);
            std::mem::discriminant(&ob_item.state).hash(&mut h);
            match &ob_item.state {
                OutboxItemState::PausedStorageFull { message }
                | OutboxItemState::Uncertain { message }
                | OutboxItemState::Failed { message, .. } => message.len().hash(&mut h),
                _ => {}
            }
            rows.push(MessageListRow {
                key: format!("ob:{}", ob_item.client_message_id),
                height_sig: h.finish(),
                kind: MessageListRowKind::Outbox { outbox_idx },
                top_gap: space::GROUP,
                bottom_pad: px(0.0),
                turn_idx: None,
                locate_bar: None,
            });
        }

        if !session.running
            && show_waiting_row
            && let Some(started_ms) = optimistic_working_started_ms
        {
            rows.push(MessageListRow {
                key: format!("ob-work:{}", session.id),
                height_sig: 1,
                kind: MessageListRowKind::OutboxWorking { started_ms },
                top_gap: space::SECTION,
                bottom_pad: px(0.0),
                turn_idx: None,
                locate_bar: None,
            });
        }

        if session.compacting {
            rows.push(MessageListRow {
                key: format!("compacting:{}", session.id),
                height_sig: 1,
                kind: MessageListRowKind::Compacting,
                top_gap: space::GROUP,
                bottom_pad: px(0.0),
                turn_idx: None,
                locate_bar: None,
            });
        }

        if self.branch_summarizing_sessions.contains(&session.id) {
            rows.push(MessageListRow {
                key: format!("branch-summarizing:{}", session.id),
                height_sig: 1,
                kind: MessageListRowKind::BranchSummarizing,
                top_gap: space::GROUP,
                bottom_pad: px(0.0),
                turn_idx: None,
                locate_bar: None,
            });
        }

        if let Some(last) = rows.last_mut() {
            last.bottom_pad = space::GROUP;
        }
        rows
    }

    fn render_virtual_row(
        &mut self,
        row: &MessageListRow,
        rctx: &VirtualRenderContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let palette = &rctx.palette;
        let session = &rctx.session;
        let turns = &rctx.prepared.turns;
        let all_tool_results = rctx.prepared.tool_results.as_ref();
        let messages_generation = rctx.prepared.messages_generation;
        let entity = &rctx.entity;

        let inner: gpui::AnyElement = match row.kind {
            MessageListRowKind::ShowEarlier {
                hidden_count,
                batch,
            } => {
                let ent_more = entity.clone();
                let earlier_label = format!("显示更早的消息（还有 {hidden_count} 轮）");
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        apply_scale(div(), scale::CAPTION_MEDIUM)
                            .id("show-earlier-turns-btn")
                            .test_support()
                            .a11y_button("show-earlier-turns-btn", earlier_label.clone())
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::FULL)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .bg(palette.bg_surface)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .on_click(move |_, _, cx| {
                                #[cfg(feature = "test-support")]
                                crate::ux_probe::mark_input("show_earlier");
                                ent_more.update(cx, |this, cx| {
                                    this.visible_turn_limit += batch;
                                    this.scroll_to_top(cx);
                                    cx.notify();
                                });
                            })
                            .child(cjk_inline_label(earlier_label)),
                    )
                    .into_any_element()
            }
            MessageListRowKind::TurnCompaction { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let turn_key = turn_stable_key(&prepared_turn.turn, turn_idx);
                let turn_locate = rctx
                    .active_locate
                    .as_ref()
                    .filter(|(t_idx, _, _, _)| *t_idx == turn_idx)
                    .map(|(_, eid, q, alpha)| (eid.as_str(), q.as_str(), *alpha));
                self.render_turn_compaction_row(
                    &prepared_turn.turn,
                    &turn_key,
                    turn_locate,
                    rctx.mono_family.clone(),
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::TurnSummary { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let turn_key = turn_stable_key(&prepared_turn.turn, turn_idx);
                let turn_locate = rctx
                    .active_locate
                    .as_ref()
                    .filter(|(t_idx, _, _, _)| *t_idx == turn_idx)
                    .map(|(_, eid, q, alpha)| (eid.as_str(), q.as_str(), *alpha));
                self.render_turn_summary_row(
                    &prepared_turn.turn,
                    &turn_key,
                    turn_locate,
                    rctx.mono_family.clone(),
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::TurnUser { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let Some(ref user_entry) = prepared_turn.turn.user else {
                    return div().into_any_element();
                };
                let turn_key = turn_stable_key(&prepared_turn.turn, turn_idx);
                let user_locate = rctx
                    .active_locate
                    .as_ref()
                    .filter(|(t_idx, _, _, _)| *t_idx == turn_idx)
                    .and_then(|(_, eid, q, alpha)| {
                        (user_entry.id.as_deref() == Some(eid.as_str()))
                            .then_some((q.as_str(), *alpha))
                    });
                self.render_user_bubble(
                    &session.id,
                    session.running,
                    &turn_key,
                    user_entry,
                    user_locate,
                    rctx.viewport_w,
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::TurnProcessSegment { turn_idx, seg_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let is_live_turn = rctx.live_turn_idx == Some(turn_idx);
                self.render_turn_process_segment_row(
                    session,
                    turn_idx,
                    prepared_turn,
                    seg_idx,
                    all_tool_results,
                    messages_generation,
                    is_live_turn,
                    rctx.mono_family.clone(),
                    &rctx.markdown_style,
                    rctx.reduce_motion,
                    rctx.running_light_allowed,
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::TurnVisibleItem {
                turn_idx,
                seg_idx,
                visible_idx,
            } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let is_live_turn = rctx.live_turn_idx == Some(turn_idx);
                self.render_turn_visible_item_row(
                    session,
                    turn_idx,
                    prepared_turn,
                    seg_idx,
                    visible_idx,
                    all_tool_results,
                    messages_generation,
                    is_live_turn,
                    rctx.mono_family.clone(),
                    &rctx.markdown_style,
                    rctx.reduce_motion,
                    rctx.running_light_allowed,
                    rctx.transparency_enabled,
                    rctx.scale_factor,
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::TurnFinalMarkdown { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let is_live_turn = rctx.live_turn_idx == Some(turn_idx);
                self.render_turn_final_markdown_row(
                    turn_idx,
                    prepared_turn,
                    is_live_turn,
                    &rctx.markdown_style,
                    rctx.reduce_motion,
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::TurnAssistantError { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let is_live_turn = rctx.live_turn_idx == Some(turn_idx);
                self.render_turn_assistant_error_row(
                    session,
                    turn_idx,
                    prepared_turn,
                    is_live_turn,
                    rctx.mono_family.clone(),
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::TurnAssistantAborted { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let turn_key = turn_stable_key(&prepared_turn.turn, turn_idx);
                apply_scale(div(), scale::UI)
                    .id(SharedString::from(format!("assistant-aborted-{turn_key}")))
                    .test_support()
                    .text_color(palette.text_muted)
                    .child("已停止生成")
                    .into_any_element()
            }
            MessageListRowKind::TurnAssistantSteered { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let turn_key = turn_stable_key(&prepared_turn.turn, turn_idx);
                apply_scale(div(), scale::UI)
                    .id(SharedString::from(format!("assistant-steered-{turn_key}")))
                    .test_support()
                    .text_color(palette.text_muted)
                    .child("已转向新指令")
                    .into_any_element()
            }
            MessageListRowKind::TurnAssistantFooter { turn_idx } => {
                let Some(prepared_turn) = turns.get(turn_idx) else {
                    return div().into_any_element();
                };
                let is_live_turn = rctx.live_turn_idx == Some(turn_idx);
                self.render_turn_assistant_footer_row(
                    session,
                    turn_idx,
                    prepared_turn,
                    is_live_turn,
                    rctx.mono_family.clone(),
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            MessageListRowKind::Outbox { outbox_idx } => {
                let Some(ob_item) = rctx.outbox_items.get(outbox_idx) else {
                    return div().into_any_element();
                };
                self.render_outbox_bubble(&session.id, ob_item, palette, entity, window, cx)
            }
            MessageListRowKind::OutboxWorking { started_ms } => self.render_optimistic_working_row(
                &session.id,
                started_ms,
                rctx.running_light_allowed,
                palette,
                window,
                cx,
            ),
            MessageListRowKind::Compacting => {
                let now = cx.background_executor().now();
                let started_instant = *self
                    .turn_started_instants
                    .entry(format!("compacting:{}", session.id))
                    .or_insert(now);
                div()
                    .id("session-compacting-status")
                    .test_support()
                    .w_full()
                    .h(height::COMPACT)
                    .px(px(0.0))
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(motion::animated_spinner(
                        format!("compacting-spin-{}", session.id),
                        px(16.0),
                        palette.accent_ink,
                        rctx.running_light_allowed,
                        window,
                        cx,
                    ))
                    .child(render_running_light_label_with_scale(
                        "正在压缩上下文…",
                        rctx.running_light_allowed,
                        started_instant,
                        palette.text_secondary,
                        palette.text_primary,
                        scale::UI,
                        window,
                        cx,
                    ))
                    .into_any_element()
            }
            MessageListRowKind::BranchSummarizing => {
                let now = cx.background_executor().now();
                let started_instant = *self
                    .turn_started_instants
                    .entry(format!("branch-summarizing:{}", session.id))
                    .or_insert(now);
                let sid_cancel = session.id.clone();
                let ent_cancel = entity.clone();
                div()
                    .id("branch-summarizing-row")
                    .test_support()
                    .a11y_status("branch-summarizing-row", "正在总结所选分支")
                    .w_full()
                    .h(height::COMPACT)
                    .px(px(0.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::INLINE)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .min_w_0()
                            .child(motion::animated_spinner(
                                format!("branch-summarizing-spin-{}", session.id),
                                px(16.0),
                                palette.accent_ink,
                                rctx.running_light_allowed,
                                window,
                                cx,
                            ))
                            .child(render_running_light_label_with_scale(
                                "正在总结所选分支…",
                                rctx.running_light_allowed,
                                started_instant,
                                palette.text_secondary,
                                palette.text_primary,
                                scale::UI,
                                window,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .id("branch-summarizing-cancel-btn")
                            .test_support()
                            .a11y_button("branch-summarizing-cancel-btn", "取消总结")
                            .desktop_tooltip(
                                SharedString::from(format!(
                                    "tooltip-branch-summarizing-cancel-{}",
                                    session.id
                                )),
                                "取消总结",
                            )
                            .w(height::COMPACT)
                            .h(height::COMPACT)
                            .flex_shrink_0()
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| {
                                s.bg(palette.bg_item_hover)
                                    .text_color(palette.status_danger)
                            })
                            .on_click(move |_, _, cx| {
                                let s = sid_cancel.clone();
                                ent_cancel.update(cx, |_, cx| {
                                    cx.emit(MessageListEvent::CancelBranchSummary(s));
                                });
                            })
                            .child(Icon::new(IconName::X).size(px(14.0))),
                    )
                    .into_any_element()
            }
        };

        let content = if let Some((alpha, is_primary, continue_up)) = row.locate_bar {
            let mut bar_color = palette.accent_ink;
            bar_color.a *= alpha;
            let bar = div()
                .absolute()
                .top(if continue_up { -row.top_gap } else { px(0.0) })
                .bottom_0()
                .left(px(-10.0))
                .w(px(2.0))
                .rounded(radius::FULL)
                .bg(bar_color);
            if is_primary {
                div()
                    .id("located-search-hit-turn")
                    .test_support()
                    .relative()
                    .w_full()
                    .child(bar)
                    .child(inner)
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .w_full()
                    .child(bar)
                    .child(inner)
                    .into_any_element()
            }
        } else {
            inner
        };

        div()
            .w_full()
            .pt(row.top_gap)
            .pb(row.bottom_pad)
            .px(space::GROUP)
            .relative()
            .top(rctx.reveal_dy)
            .opacity(rctx.reveal_op)
            .child(
                div()
                    .w_full()
                    .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                    .mx_auto()
                    .child(content),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_compaction_row(
        &mut self,
        turn: &Turn,
        turn_key: &str,
        locate_highlight: Option<(&str, &str, f32)>,
        _mono_family: SharedString,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        // Standalone `compactionSummary` Assistant reply bubble (`ln9GA` / `z9Bj5e`, collapsed by default)
        let Some(ref comp_entry) = turn.compaction else {
            return div().into_any_element();
        };
        {
            let summary_raw = extract_message_text(&comp_entry.raw);
            let summary_text = if summary_raw.trim().is_empty() {
                "已完成上下文压缩，较早对话已整理为摘要。".to_owned()
            } else {
                summary_raw
            };
            let ts_label = (comp_entry.timestamp_ms > 0)
                .then(|| format_timestamp_hhmm(comp_entry.timestamp_ms))
                .flatten();

            let comp_key = format!("compaction:{turn_key}");
            let is_open = self.expanded_compactions.contains(&comp_key);
            let ent_toggle = entity.clone();
            let toggle_key = comp_key.clone();
            let hdr_id = SharedString::from(format!("compaction-hdr-{turn_key}"));
            let (hdr_hovered, hdr_hs) =
                motion::PointerFlag::keyed(format!("hover-compaction-hdr-{turn_key}"), window, cx);
            let hdr_hover_t = motion::animated_state_progress(
                format!("compaction-hdr-{turn_key}"),
                hdr_hovered,
                window,
                cx,
            );
            let hdr_fg =
                motion::lerp_hsla(palette.text_secondary, palette.text_primary, hdr_hover_t);

            // Matches normal tool row (`BuK2W` / `normal_card.rs`):
            // `28px` frameless row, `16×16` `circle-check` (`$status-success`), `$font-ui`
            // `$text-secondary` -> hover `$text-primary`, right-aligned `$font-caption` time + chevron.
            let header = apply_scale(div(), scale::UI)
                .id(hdr_id.clone())
                .test_support()
                .a11y_toggle_button(hdr_id, "上下文已压缩", is_open)
                .aria_expanded(is_open)
                .w_full()
                .h(height::COMPACT)
                .px(px(0.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .text_color(hdr_fg)
                .on_hover(move |active, w, cx| {
                    if *active {
                        motion::PointerFlag::enter(&hdr_hs, w, cx);
                    } else {
                        motion::PointerFlag::set(&hdr_hs, false, cx);
                    }
                })
                .on_click(move |_, _, cx| {
                    let k = toggle_key.clone();
                    ent_toggle.update(cx, |this, cx| {
                        this.auto_follow_bottom = false;
                        if !this.expanded_compactions.remove(&k) {
                            this.expanded_compactions.insert(k);
                        }
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .min_w_0()
                        .child(
                            Icon::new(IconName::CircleCheck)
                                .size(icon::MD)
                                .text_color(palette.status_warning),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(cjk_inline_label("上下文已压缩")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .flex_shrink_0()
                        .children(ts_label.map(|hhmm| {
                            apply_scale(div(), scale::CAPTION)
                                .font_features(motion::tabular_nums_features())
                                .text_color(palette.text_muted)
                                .child(SharedString::from(hhmm))
                        }))
                        .child(motion::animated_chevron(
                            format!("compaction-chev-{turn_key}"),
                            is_open,
                            false,
                            px(16.0),
                            hdr_fg,
                            window,
                            cx,
                        )),
                );

            let mut container = div()
                .id(SharedString::from(format!("turn-compaction-{turn_key}")))
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .child(header);

            let copy_id = SharedString::from(format!("compaction-copy-{turn_key}"));
            let is_copied = self.copy_tracker.is_copied(copy_id.as_ref());
            let copy_text = summary_text.clone();
            let copy_id_click = copy_id.clone();
            let ent_copy = entity.clone();

            if let Some(animated_body) = motion::animated_collapse_with_exit(
                format!("compaction-body-{turn_key}"),
                is_open,
                window,
                cx,
                |interactive, window, cx| {
                    let copy_btn_id = SharedString::from(format!("compaction-copy-btn-{turn_key}"));
                    let copy_btn = if interactive {
                        div()
                            .id(copy_btn_id.clone())
                            .test_support()
                            .a11y_button(copy_btn_id.clone(), "复制压缩摘要")
                            .desktop_tooltip(
                                SharedString::from(format!("tooltip-compaction-copy-{turn_key}")),
                                "复制压缩摘要",
                            )
                            .w(height::COMPACT)
                            .h(height::COMPACT)
                            .flex_shrink_0()
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                                ent_copy.update(cx, |this, cx| {
                                    this.record_copied(copy_id_click.clone(), "已复制压缩摘要", cx);
                                });
                            })
                            .child(motion::animated_copy_icon(
                                copy_btn_id,
                                is_copied,
                                px(14.0),
                                if is_copied {
                                    palette.status_success
                                } else {
                                    palette.text_secondary
                                },
                                window,
                                cx,
                            ))
                            .into_any_element()
                    } else {
                        div()
                            .w(height::COMPACT)
                            .h(height::COMPACT)
                            .flex_shrink_0()
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Copy)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary),
                            )
                            .into_any_element()
                    };

                    // Matches normal tool expanded body (`VwO1J` / `normal_card.rs`):
                    // `16px` left gutter with centered `2px` `$border-subtle` vertical guide rail,
                    // `8px` gap (`24px` total indent), and `$bg-surface` `4px` radius `12px` padding
                    // summary block + `28×28` top-right copy button.
                    let guide_rail = div()
                        .w(px(16.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .pt(px(2.0))
                        .pb(px(4.0))
                        .child(
                            div()
                                .w(px(2.0))
                                .h_full()
                                .rounded(radius::FULL)
                                .bg(palette.border_subtle),
                        );

                    let right_col = div()
                        .flex_1()
                        .min_w_0()
                        .pt(space::MICRO)
                        .pb(space::MICRO)
                        .child(
                            div()
                                .w_full()
                                .p(space::COMPONENT)
                                .rounded(radius::CONTROL)
                                .bg(palette.bg_surface)
                                .flex()
                                .items_start()
                                .justify_between()
                                .gap(space::COMPONENT)
                                .child(
                                    apply_scale(div(), scale::CAPTION)
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(palette.text_secondary)
                                        .child(if let Some((_, q, alpha)) = locate_highlight {
                                            render_located_text(
                                                &summary_text,
                                                q,
                                                alpha,
                                                palette.text_secondary,
                                                palette,
                                            )
                                        } else {
                                            SharedString::from(summary_text.clone())
                                                .into_any_element()
                                        }),
                                )
                                .child(copy_btn),
                        );

                    div()
                        .w_full()
                        .flex()
                        .gap(space::INLINE)
                        .child(guide_rail)
                        .child(right_col)
                        .into_any_element()
                },
            ) {
                container = container.child(animated_body);
            }

            container.into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_summary_row(
        &mut self,
        turn: &Turn,
        turn_key: &str,
        locate_highlight: Option<(&str, &str, f32)>,
        _mono_family: SharedString,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        // Standalone `branchSummary` Assistant reply bubble (`ESzBd`, collapsed by default)
        let Some(ref sum_entry) = turn.summary else {
            return div().into_any_element();
        };
        let summary_raw = extract_message_text(&sum_entry.raw);
        let summary_text = if summary_raw.trim().is_empty() {
            "已完成所选分支的上下文总结。".to_owned()
        } else {
            summary_raw
        };
        let ts_label = (sum_entry.timestamp_ms > 0)
            .then(|| format_timestamp_hhmm(sum_entry.timestamp_ms))
            .flatten();

        let sum_key = format!("summary:{turn_key}");
        let is_open = self.expanded_summaries.contains(&sum_key);
        let ent_toggle = entity.clone();
        let toggle_key = sum_key.clone();
        let hdr_id = SharedString::from(format!("summary-hdr-{turn_key}"));
        let (hdr_hovered, hdr_hs) =
            motion::PointerFlag::keyed(format!("hover-summary-hdr-{turn_key}"), window, cx);
        let hdr_hover_t = motion::animated_state_progress(
            format!("summary-hdr-{turn_key}"),
            hdr_hovered,
            window,
            cx,
        );
        let hdr_fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, hdr_hover_t);

        let header = apply_scale(div(), scale::UI)
            .id(hdr_id.clone())
            .test_support()
            .a11y_toggle_button(hdr_id, "分支已总结", is_open)
            .aria_expanded(is_open)
            .w_full()
            .h(height::COMPACT)
            .px(px(0.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .text_color(hdr_fg)
            .on_hover(move |active, w, cx| {
                if *active {
                    motion::PointerFlag::enter(&hdr_hs, w, cx);
                } else {
                    motion::PointerFlag::set(&hdr_hs, false, cx);
                }
            })
            .on_click(move |_, _, cx| {
                let k = toggle_key.clone();
                ent_toggle.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    if !this.expanded_summaries.remove(&k) {
                        this.expanded_summaries.insert(k);
                    }
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .min_w_0()
                    .child(
                        Icon::new(IconName::GitBranch)
                            .size(px(16.0))
                            .text_color(palette.accent_ink),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(cjk_inline_label("分支已总结")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .flex_shrink_0()
                    .children(ts_label.map(|hhmm| {
                        apply_scale(div(), scale::CAPTION)
                            .font_features(motion::tabular_nums_features())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(hhmm))
                    }))
                    .child(motion::animated_chevron(
                        format!("summary-chev-{turn_key}"),
                        is_open,
                        false,
                        px(16.0),
                        hdr_fg,
                        window,
                        cx,
                    )),
            );

        let mut container = div()
            .id(SharedString::from(format!("turn-summary-{turn_key}")))
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .child(header);

        let copy_id = SharedString::from(format!("branch-summary-{turn_key}"));
        let is_copied = self.copy_tracker.is_copied(copy_id.as_ref());
        let copy_text = summary_text.clone();
        let copy_id_click = copy_id.clone();
        let ent_copy = entity.clone();

        if let Some(animated_body) = motion::animated_collapse_with_exit(
            format!("summary-body-{turn_key}"),
            is_open,
            window,
            cx,
            |interactive, window, cx| {
                let copy_btn_id = SharedString::from(format!("summary-copy-btn-{turn_key}"));
                let copy_btn = if interactive {
                    div()
                        .id(copy_btn_id.clone())
                        .test_support()
                        .a11y_button(copy_btn_id.clone(), "复制分支总结")
                        .desktop_tooltip(
                            SharedString::from(format!("tooltip-summary-copy-{turn_key}")),
                            "复制分支总结",
                        )
                        .w(height::COMPACT)
                        .h(height::COMPACT)
                        .flex_shrink_0()
                        .rounded(radius::CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(palette.bg_item_hover))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                            ent_copy.update(cx, |this, cx| {
                                this.record_copied(copy_id_click.clone(), "已复制分支总结", cx);
                            });
                        })
                        .child(motion::animated_copy_icon(
                            copy_btn_id,
                            is_copied,
                            px(14.0),
                            if is_copied {
                                palette.status_success
                            } else {
                                palette.text_secondary
                            },
                            window,
                            cx,
                        ))
                        .into_any_element()
                } else {
                    div()
                        .w(height::COMPACT)
                        .h(height::COMPACT)
                        .flex_shrink_0()
                        .rounded(radius::CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Copy)
                                .size(px(14.0))
                                .text_color(palette.text_secondary),
                        )
                        .into_any_element()
                };

                let guide_rail = div()
                    .w(px(16.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .pt(px(2.0))
                    .pb(px(4.0))
                    .child(
                        div()
                            .w(px(2.0))
                            .h_full()
                            .rounded(radius::FULL)
                            .bg(palette.border_subtle),
                    );

                let right_col = div()
                    .flex_1()
                    .min_w_0()
                    .pt(space::MICRO)
                    .pb(space::MICRO)
                    .child(
                        div()
                            .w_full()
                            .p(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .bg(palette.bg_surface)
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(space::COMPONENT)
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(palette.text_secondary)
                                    .child(if let Some((_, q, alpha)) = locate_highlight {
                                        render_located_text(
                                            &summary_text,
                                            q,
                                            alpha,
                                            palette.text_secondary,
                                            palette,
                                        )
                                    } else {
                                        SharedString::from(summary_text.clone()).into_any_element()
                                    }),
                            )
                            .child(copy_btn),
                    );

                div()
                    .w_full()
                    .flex()
                    .gap(space::INLINE)
                    .child(guide_rail)
                    .child(right_col)
                    .into_any_element()
            },
        ) {
            container = container.child(animated_body);
        }

        container.into_any_element()
    }

    fn render_optimistic_working_row(
        &mut self,
        session_id: &str,
        started_ms: u64,
        running_light_allowed: bool,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let now = cx.background_executor().now();
        let started_instant = *self
            .turn_started_instants
            .entry(format!("optimistic:{session_id}:{started_ms}"))
            .or_insert(now);
        let live_elapsed_ms = now_epoch_ms().saturating_sub(started_ms);
        let label = format!("工作中 {}", format_live_duration_zh(live_elapsed_ms));
        let working_enter_key = match &self.active_working_enter_key {
            Some((s, k)) if s == session_id => k.clone(),
            _ => {
                let k = format!("working:{session_id}:{started_ms}");
                self.active_working_enter_key = Some((session_id.to_owned(), k.clone()));
                k
            }
        };
        let row = div()
            .id(SharedString::from(format!(
                "process-hdr-optimistic-{session_id}"
            )))
            .test_support()
            .w_full()
            .h(height::CONTROL)
            .border_b_1()
            .border_color(palette.bg_surface)
            .flex()
            .items_center()
            .gap(space::INLINE)
            .text_color(palette.text_secondary)
            .child(motion::animated_status_label(
                format!("process-hdr-optimistic-base-{session_id}"),
                SharedString::from(label),
                running_light_allowed,
                started_instant,
                palette.text_secondary,
                palette.text_primary,
                scale::BODY,
                window,
                cx,
            ))
            .into_any_element();
        motion::animate_working_row_enter(working_enter_key, row, true, window, cx)
    }

    fn ensure_live_elapsed_timer(
        &mut self,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !active {
            self.live_elapsed_timer_task = None;
            return;
        }
        if self.live_elapsed_timer_task.is_some() {
            return;
        }
        let win_handle = window.window_handle();
        self.live_elapsed_timer_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                let sleep_ms = weak
                    .update(cx, |this, _| {
                        let sid = this.session_id.as_deref()?;
                        let started_ms = this
                            .client
                            .snapshot()
                            .loaded_sessions
                            .get(sid)
                            .filter(|s| s.running)
                            .and_then(|s| s.active_turn_started_ms)
                            .or_else(|| {
                                this.client
                                    .with_outbox(|ob| ob.optimistic_turn_started_ms(sid))
                            });
                        let now_ms = now_epoch_ms();
                        let mut delay = next_live_second_delay_ms(started_ms, now_ms);
                        if let Some((
                            _,
                            _,
                            WorkingWaitGateState::Pending {
                                started_ms: gate_start,
                            },
                        )) = this.working_wait_gate.as_ref()
                        {
                            let rem = WORKING_WAIT_GATE_MS
                                .saturating_sub(now_ms.saturating_sub(*gate_start));
                            if rem > 0 {
                                delay = delay.min(rem.clamp(16, WORKING_WAIT_GATE_MS) + 8);
                            }
                        }
                        Some(delay)
                    })
                    .ok()
                    .flatten()
                    .unwrap_or(1000);
                cx.background_executor()
                    .timer(Duration::from_millis(sleep_ms))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        let Some(ref sid) = this.session_id else {
                            this.live_elapsed_timer_task = None;
                            return false;
                        };
                        let has_optimistic = this
                            .client
                            .with_outbox(|ob| ob.optimistic_turn_started_ms(sid).is_some());
                        let still_running =
                            has_optimistic
                                || this.client.snapshot().loaded_sessions.get(sid).is_some_and(
                                    |s| {
                                        s.running
                                            || s.runbook_executions
                                                .iter()
                                                .any(|e| e.status == "running")
                                    },
                                );
                        if !still_running {
                            this.live_elapsed_timer_task = None;
                            cx.notify();
                            return false;
                        }
                        let Ok(active) = win_handle.update(cx, |_, window, _| {
                            let vp = window.viewport_size();
                            window.is_window_active()
                                && window.is_visible()
                                && f32::from(vp.width) > 1.0
                                && f32::from(vp.height) > 1.0
                        }) else {
                            this.live_elapsed_timer_task = None;
                            return false;
                        };
                        if active {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_process_segment_row(
        &mut self,
        session: &SessionViewSnapshot,
        turn_idx: usize,
        prepared_turn: &PreparedTurn,
        seg_idx: usize,
        all_tool_results: &ToolResults,
        messages_generation: u64,
        is_live_turn: bool,
        mono_family: SharedString,
        markdown_style: &TextViewStyle,
        reduce_motion: bool,
        running_light_allowed: bool,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tool_results = all_tool_results.by_call_id();
        let turn = &prepared_turn.turn;
        let turn_key = turn_stable_key(turn, turn_idx);
        let Some(split) = prepared_turn.split.as_ref() else {
            return div().into_any_element();
        };
        let segments = &prepared_turn.segments;
        let Some(segment) = segments.get(seg_idx) else {
            return div().into_any_element();
        };

        // Track live elapsed instant for `RunningLight` sweep
        let now = cx.background_executor().now();
        let started_instant = *self
            .turn_started_instants
            .entry(turn_key.clone())
            .or_insert(now);

        let live_elapsed_ms = if is_live_turn {
            session
                .active_turn_started_ms
                .map(|start_ms| now_epoch_ms().saturating_sub(start_ms))
                .unwrap_or_else(|| {
                    now.saturating_duration_since(started_instant).as_millis() as u64
                })
        } else {
            split.total_duration_ms
        };

        let total_segments = segments.len();
        let has_final_text = !split.final_text.trim().is_empty();
        let Some(sub_label) = Self::resolve_process_segment_sub_label(
            session,
            split,
            segment,
            seg_idx,
            tool_results,
            is_live_turn,
        ) else {
            return div().into_any_element();
        };
        {
            let segment_id = format!("{turn_key}:{}", segment.key);
            let expansion_key = segment
                .expansion_anchor()
                .map(|anchor| (turn_key.clone(), anchor));
            let has_expandable_parts = expansion_key.is_some();
            // Parity with web `ProcessSegment`: live process segments expand by default
            // so progress streams visibly and can be collapsed manually at any time;
            // once settled, untouched segments auto-collapse cleanly.
            let seg_expanded = expansion_key.as_ref().is_some_and(|key| {
                self.segment_expansion_overrides
                    .get(key)
                    .copied()
                    .unwrap_or(is_live_turn)
            });

            let base_header = (seg_idx == 0).then(|| {
                if is_live_turn {
                    format!("工作中 {}", format_live_duration_zh(live_elapsed_ms))
                } else {
                    format!("已工作 {}", format_duration_zh(split.total_duration_ms))
                }
            });
            let header_text = match (&base_header, &sub_label) {
                (Some(base), Some(sub)) => format!("{base} · {sub}"),
                (Some(base), None) => base.clone(),
                (None, Some(sub)) => sub.clone(),
                (None, None) => "处理过程".to_owned(),
            };

            let header_id = SharedString::from(format!("process-hdr-{segment_id}"));
            let (hdr_hovered, hdr_hs) =
                motion::PointerFlag::keyed(format!("hover-process-hdr-{segment_id}"), window, cx);
            let hdr_hover_t = motion::animated_state_progress(
                format!("process-hdr-{segment_id}"),
                hdr_hovered && has_expandable_parts,
                window,
                cx,
            );
            let hdr_fg =
                motion::lerp_hsla(palette.text_secondary, palette.text_primary, hdr_hover_t);
            let mut header = div()
                .id(header_id.clone())
                .test_support()
                .w_full()
                .h(height::CONTROL)
                .border_b_1()
                .border_color(palette.bg_surface)
                .flex()
                .items_center()
                .gap(space::INLINE)
                .text_color(hdr_fg);

            if let Some(click_key) = expansion_key {
                let expand_key = click_key.clone();
                let collapse_key = click_key.clone();
                let expand_view = entity.clone();
                let collapse_view = entity.clone();
                let current_expanded = seg_expanded;
                header = header
                    .a11y_toggle_button(header_id, header_text.clone(), seg_expanded)
                    .aria_expanded(seg_expanded)
                    .on_hover(move |active, w, cx| {
                        if *active {
                            motion::PointerFlag::enter(&hdr_hs, w, cx);
                        } else {
                            motion::PointerFlag::set(&hdr_hs, false, cx);
                        }
                    })
                    .on_a11y_action(gpui::AccessibleAction::Expand, move |_, _, cx| {
                        expand_view.update(cx, |this, cx| {
                            this.set_process_segment_expanded(&expand_key, true, cx);
                        });
                    })
                    .on_a11y_action(gpui::AccessibleAction::Collapse, move |_, _, cx| {
                        collapse_view.update(cx, |this, cx| {
                            this.set_process_segment_expanded(&collapse_key, false, cx);
                        });
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_process_segment_expanded(&click_key, !current_expanded, cx);
                    }));
            }

            let segment_active = is_live_turn
                && (seg_idx == 0
                    || segment_is_running(
                        &segment.parts,
                        tool_results,
                        is_live_turn,
                        seg_idx + 1 == total_segments,
                        has_final_text,
                    ));
            let sweep_live = segment_active && running_light_allowed;
            if let Some(base) = base_header {
                let mut label_row =
                    div()
                        .flex()
                        .items_center()
                        .child(motion::animated_status_label(
                            format!("process-hdr-base-{segment_id}"),
                            SharedString::from(base),
                            sweep_live,
                            started_instant,
                            hdr_fg,
                            palette.text_primary,
                            scale::BODY,
                            window,
                            cx,
                        ));
                if let Some(sub) = sub_label {
                    label_row = label_row.child(motion::animated_status_label(
                        format!("process-hdr-sub-{segment_id}"),
                        SharedString::from(format!(" · {sub}")),
                        sweep_live,
                        started_instant,
                        hdr_fg,
                        palette.text_primary,
                        scale::BODY,
                        window,
                        cx,
                    ));
                }
                header = header.child(label_row);
            } else {
                header = header.child(motion::animated_status_label(
                    format!("process-hdr-label-{segment_id}"),
                    SharedString::from(header_text),
                    sweep_live,
                    started_instant,
                    hdr_fg,
                    palette.text_primary,
                    scale::BODY,
                    window,
                    cx,
                ));
            }

            if has_expandable_parts {
                header = header.child(motion::animated_chevron(
                    format!("process-hdr-{segment_id}"),
                    seg_expanded,
                    false,
                    px(16.0),
                    hdr_fg,
                    window,
                    cx,
                ));
            }

            let mut seg_box = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(space::INLINE)
                .child(header);

            if has_expandable_parts
                && let Some(animated_body) = motion::animated_collapse_with_exit(
                    format!("process-body-{segment_id}"),
                    seg_expanded,
                    window,
                    cx,
                    |interactive, window, cx| {
                        let mut expanded_col = div().w_full().flex().flex_col().gap(space::INLINE);
                        if interactive {
                            let part_count = segment.parts.len();
                            for (part_idx, tp) in segment.parts.iter().enumerate() {
                                expanded_col = expanded_col.child(self.render_process_part(
                                    &turn_key,
                                    &segment_id,
                                    part_idx,
                                    part_idx + 1 == part_count && !has_final_text,
                                    tp,
                                    all_tool_results,
                                    messages_generation,
                                    is_live_turn,
                                    reduce_motion,
                                    running_light_allowed,
                                    started_instant,
                                    mono_family.clone(),
                                    markdown_style,
                                    palette,
                                    entity,
                                    window,
                                    cx,
                                ));
                            }
                        } else {
                            let inert_md_style =
                                super::markdown_view::build_markdown_style_inert(palette);
                            for (part_idx, tp) in segment.parts.iter().enumerate() {
                                expanded_col = expanded_col.child(self.render_process_part_inert(
                                    &turn_key,
                                    &segment_id,
                                    part_idx,
                                    tp,
                                    all_tool_results,
                                    messages_generation,
                                    is_live_turn,
                                    mono_family.clone(),
                                    &inert_md_style,
                                    palette,
                                    cx,
                                ));
                            }
                        }
                        expanded_col.into_any_element()
                    },
                )
            {
                seg_box = seg_box.child(animated_body);
            }

            let seg_el = seg_box.into_any_element();
            if is_live_turn && seg_idx == 0 {
                let working_enter_key = match &self.active_working_enter_key {
                    Some((s, k)) if s == &session.id => k.clone(),
                    _ => {
                        let k = format!("working:{}:{turn_key}", session.id);
                        self.active_working_enter_key = Some((session.id.clone(), k.clone()));
                        k
                    }
                };
                motion::animate_working_row_enter(working_enter_key, seg_el, true, window, cx)
            } else {
                seg_el
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_visible_item_row(
        &mut self,
        session: &SessionViewSnapshot,
        turn_idx: usize,
        prepared_turn: &PreparedTurn,
        seg_idx: usize,
        visible_idx: usize,
        all_tool_results: &ToolResults,
        messages_generation: u64,
        is_live_turn: bool,
        mono_family: SharedString,
        markdown_style: &TextViewStyle,
        reduce_motion: bool,
        running_light_allowed: bool,
        transparency_enabled: bool,
        scale_factor: f32,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tool_results = all_tool_results.by_call_id();
        let turn_key = turn_stable_key(&prepared_turn.turn, turn_idx);
        let Some(segment) = prepared_turn.segments.get(seg_idx) else {
            return div().into_any_element();
        };
        let Some(item) = prepared_turn
            .visible_groups
            .get(seg_idx)
            .and_then(|v| v.get(visible_idx))
        else {
            return div().into_any_element();
        };
        let now = cx.background_executor().now();
        let started_instant = *self
            .turn_started_instants
            .entry(turn_key.clone())
            .or_insert(now);

        match item {
            PreparedVisibleItem::CodemodeGroup {
                group_key,
                part_indices,
            } => {
                let items: Vec<(&TurnPart, &ToolCallPart)> = part_indices
                    .iter()
                    .filter_map(|&p_idx| {
                        let tp = segment.parts.get(p_idx)?;
                        let ConversationPart::Special { call, .. } = &tp.part else {
                            return None;
                        };
                        Some((tp, call))
                    })
                    .collect();
                self.render_codemode_group_surface(
                    session,
                    group_key,
                    &items,
                    tool_results,
                    messages_generation,
                    is_live_turn,
                    running_light_allowed,
                    mono_family,
                    palette,
                    entity,
                    window,
                    cx,
                )
            }
            PreparedVisibleItem::Single { part_idx } => {
                let v_idx = *part_idx;
                let Some(tp) = segment.parts.get(v_idx) else {
                    return div().into_any_element();
                };
                match &tp.part {
                    ConversationPart::Text(txt) if !txt.trim().is_empty() => {
                        let stream_key = visible_text_stream_key(&turn_key, seg_idx, v_idx);
                        // Intermediate visible text already precedes a tool call or image in
                        // `split_turn`, so it is already complete and must never replay entrance.
                        let synced = self.markdown_store.sync_entry_paced(
                            &stream_key,
                            txt,
                            false,
                            reduce_motion,
                            window,
                            cx,
                        );
                        super::markdown_view::render_assistant_markdown_with_copy_notice(
                            &synced.entity,
                            synced.keep_stream_motion,
                            reduce_motion,
                            palette,
                            markdown_style.clone(),
                            Some(Self::markdown_code_copied_callback(entity)),
                        )
                        .into_any_element()
                    }
                    ConversationPart::Special { kind, call } => self.render_special_tool_surface(
                        session,
                        &tp.entry_key,
                        *kind,
                        call,
                        all_tool_results.for_special(*kind, &tp.entry_key, &call.id),
                        all_tool_results.deprecated_runbooks(),
                        messages_generation,
                        is_live_turn && (*kind != SpecialToolKind::Runbook || tp.is_final_entry),
                        running_light_allowed,
                        started_instant,
                        mono_family,
                        transparency_enabled,
                        scale_factor,
                        palette,
                        entity,
                        window,
                        cx,
                    ),
                    ConversationPart::Image(img_part) => {
                        if let Some(img_arc) = self.resolve_image_part(&session.id, img_part, cx) {
                            let mut seg_entries = Vec::new();
                            let mut my_q_idx = 0usize;
                            for (p_idx, candidate) in segment.parts.iter().enumerate() {
                                if let ConversationPart::Image(part) = &candidate.part
                                    && let Some(arc) =
                                        self.resolve_image_part(&session.id, part, cx)
                                {
                                    if p_idx == v_idx {
                                        my_q_idx = seg_entries.len();
                                    }
                                    seg_entries.push(LightboxQueueEntry {
                                        title: SharedString::from(format!(
                                            "诊断结果截图 {}",
                                            seg_entries.len() + 1
                                        )),
                                        dimensions: None,
                                        image: arc,
                                        env_context: part.env_context.clone(),
                                    });
                                }
                            }
                            let ro_queue = (seg_entries.len() > 1).then(|| LightboxReadOnlyQueue {
                                entries: Arc::new(seg_entries),
                                index: my_q_idx,
                            });
                            let ent_open = entity.clone();
                            let img_open = Arc::clone(&img_arc);
                            let env_ctx = img_part.env_context.clone();
                            let asst_img_id =
                                SharedString::from(format!("assistant-img-{turn_key}-{v_idx}"));
                            div()
                                .id(asst_img_id.clone())
                                .test_support()
                                .a11y_button(asst_img_id, "预览诊断结果截图")
                                .max_w(px(420.0))
                                .rounded(radius::ROW)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .overflow_hidden()
                                .on_click(move |_, w, cx| {
                                    let prior = w.focused(cx);
                                    ent_open.update(cx, |_, cx| {
                                        cx.emit(MessageListEvent::OpenLightbox(
                                            LightboxImageTarget {
                                                title: SharedString::from(format!(
                                                    "诊断结果截图 {}",
                                                    my_q_idx + 1
                                                )),
                                                dimensions: None,
                                                image: Arc::clone(&img_open),
                                                prior_focus: prior,
                                                env_context: env_ctx.clone(),
                                                draft_image_handle: None,
                                                readonly_queue: ro_queue.clone(),
                                            },
                                        ));
                                    });
                                })
                                .child(
                                    img(ImageSource::Image(img_arc))
                                        .max_h(px(280.0))
                                        .object_fit(ObjectFit::Contain),
                                )
                                .into_any_element()
                        } else {
                            div().into_any_element()
                        }
                    }
                    ConversationPart::Tools(calls) => {
                        let mut visible_tools = div().w_full().flex().flex_col().gap(space::INLINE);
                        for call in calls {
                            visible_tools = visible_tools.child(self.render_normal_tool_row(
                                call,
                                all_tool_results.for_normal(&tp.entry_key, call),
                                messages_generation,
                                is_live_turn,
                                running_light_allowed,
                                started_instant,
                                mono_family.clone(),
                                palette,
                                entity,
                                window,
                                cx,
                            ));
                        }
                        visible_tools.into_any_element()
                    }
                    _ => div().into_any_element(),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_final_markdown_row(
        &mut self,
        turn_idx: usize,
        prepared_turn: &PreparedTurn,
        is_live_turn: bool,
        markdown_style: &TextViewStyle,
        reduce_motion: bool,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let Some(split) = prepared_turn.split.as_ref() else {
            return div().into_any_element();
        };
        if split.final_text.trim().is_empty() {
            return div().into_any_element();
        }
        let turn_key = turn_stable_key(&prepared_turn.turn, turn_idx);
        let stream_key = final_markdown_stream_key(&turn_key, prepared_turn.turn.assistants.len());
        let synced = self.markdown_store.sync_entry_paced(
            &stream_key,
            &split.final_text,
            is_live_turn,
            reduce_motion,
            window,
            cx,
        );
        let md_el = super::markdown_view::render_assistant_markdown_with_copy_notice(
            &synced.entity,
            synced.keep_stream_motion,
            reduce_motion,
            palette,
            markdown_style.clone(),
            Some(Self::markdown_code_copied_callback(entity)),
        )
        .into_any_element();
        motion::animate_stream_rise_enter(stream_key, md_el, synced.freshly_started, window, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_assistant_error_row(
        &mut self,
        session: &SessionViewSnapshot,
        turn_idx: usize,
        prepared_turn: &PreparedTurn,
        is_live_turn: bool,
        mono_family: SharedString,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let turn = &prepared_turn.turn;
        let turn_key = turn_stable_key(turn, turn_idx);
        let empty_split;
        let split = match prepared_turn.split.as_ref() {
            Some(s) => s,
            None => {
                empty_split = split_turn(&turn.assistants);
                &empty_split
            }
        };
        let effective_error =
            Self::resolve_turn_effective_error(session, turn, split, is_live_turn);

        // Standard assistant error prose (`{服务名} {故障现象}，{处理指引}。` + single collapsed `详情` block)
        let Some(ref err_pres) = effective_error else {
            return div().into_any_element();
        };
        {
            let mut err_col = div()
                .id(SharedString::from(format!("assistant-error-{turn_key}")))
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .gap(space::INLINE)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(space::INLINE)
                        .child(
                            div().pt(px(4.0)).flex_shrink_0().child(
                                Icon::new(IconName::CircleAlert)
                                    .size(icon::MD)
                                    .text_color(palette.status_danger),
                            ),
                        )
                        .child(
                            apply_scale(div(), scale::BODY)
                                .flex_1()
                                .min_w_0()
                                .text_color(palette.text_primary)
                                .child(SharedString::from(err_pres.headline.clone())),
                        ),
                );

            if let Some(ref raw_detail) = err_pres.raw_detail {
                let det_key = format!("err-detail:{turn_key}");
                let det_open = self.expanded_error_details.contains(&det_key);
                let ent_det = entity.clone();
                let k_det = det_key.clone();
                let det_btn_id = SharedString::from(format!("assistant-err-detail-btn-{turn_key}"));
                err_col = err_col.child(
                    apply_scale(div(), scale::CAPTION)
                        .id(det_btn_id.clone())
                        .test_support()
                        .a11y_toggle_button(det_btn_id, "错误详情", det_open)
                        .h(height::INLINE)
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .text_color(palette.text_secondary)
                        .hover(|s| s.text_color(palette.text_primary))
                        .on_click(move |_, _, cx| {
                            let k = k_det.clone();
                            ent_det.update(cx, |this, cx| {
                                this.auto_follow_bottom = false;
                                if !this.expanded_error_details.remove(&k) {
                                    this.expanded_error_details.insert(k);
                                }
                                cx.notify();
                            });
                        })
                        .child(cjk_inline_label("详情"))
                        .child(motion::animated_chevron(
                            format!("assistant-err-det-{turn_key}"),
                            det_open,
                            false,
                            px(14.0),
                            palette.text_secondary,
                            window,
                            cx,
                        )),
                );
                if let Some(animated_err) = motion::animated_collapse_with_exit(
                    format!("assistant-err-det-body-{turn_key}"),
                    det_open,
                    window,
                    cx,
                    |interactive, window, cx| {
                        if !interactive {
                            return render_copyable_text_block_inert(
                                raw_detail.clone(),
                                true,
                                mono_family.clone(),
                                palette,
                            )
                            .into_any_element();
                        }
                        let blk_id = SharedString::from(format!("assistant-err-raw-{turn_key}"));
                        let copied = self.copy_tracker.is_copied(blk_id.as_ref());
                        render_copyable_text_block(
                            blk_id,
                            raw_detail.clone(),
                            true,
                            mono_family.clone(),
                            copied,
                            palette,
                            |this, cid, _, cx| {
                                this.record_copied(cid, "已复制错误详情", cx);
                            },
                            window,
                            cx,
                        )
                        .into_any_element()
                    },
                ) {
                    err_col = err_col.child(animated_err);
                }
            }
            err_col.into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_assistant_footer_row(
        &mut self,
        session: &SessionViewSnapshot,
        turn_idx: usize,
        prepared_turn: &PreparedTurn,
        is_live_turn: bool,
        _mono_family: SharedString,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let turn = &prepared_turn.turn;
        let turn_key = turn_stable_key(turn, turn_idx);
        let empty_split;
        let split = match prepared_turn.split.as_ref() {
            Some(s) => s,
            None => {
                empty_split = split_turn(&turn.assistants);
                &empty_split
            }
        };
        let effective_error =
            Self::resolve_turn_effective_error(session, turn, split, is_live_turn);

        // Persistent bottom `24px` action bar (`VS7mw`): disabled (`opacity: 0.35`) while generating,
        // unlocked with right-aligned `HH:mm` timestamp once turn finishes.
        {
            let copy_text = if !split.final_text.trim().is_empty() {
                split.final_text.clone()
            } else if let Some(ref e) = effective_error {
                e.headline.clone()
            } else {
                String::new()
            };
            let copy_id = SharedString::from(format!("assistant-copy-{turn_key}"));
            let is_copied = !is_live_turn && self.copy_tracker.is_copied(copy_id.as_ref());
            let copy_id_click = copy_id.clone();
            let ent_copy = entity.clone();

            let user_text_for_turn = turn
                .user
                .as_ref()
                .map(|u| extract_message_text(&u.raw))
                .unwrap_or_default();
            let user_images_for_turn = turn
                .user
                .as_ref()
                .map(|u| extract_user_images(&u.raw))
                .unwrap_or_default();
            let real_user_eid = turn
                .user
                .as_ref()
                .and_then(|u| u.id.as_deref())
                .filter(|id| is_real_entry_id(id))
                .map(str::to_owned);
            let real_fork_eid = split
                .final_entry_id
                .as_deref()
                .filter(|id| is_real_entry_id(id))
                .map(str::to_owned)
                .or_else(|| {
                    turn.assistants
                        .last()
                        .and_then(|a| a.id.as_deref())
                        .filter(|id| is_real_entry_id(id))
                        .map(str::to_owned)
                });

            let mutating_busy = session.running || self.action_in_flight;
            let fork_disabled = mutating_busy || real_fork_eid.is_none();
            let retry_disabled = mutating_busy
                || real_user_eid.is_none()
                || (user_text_for_turn.trim().is_empty() && user_images_for_turn.is_empty());

            let sid_fork = session.id.clone();
            let fork_eid = real_fork_eid.unwrap_or_default();
            let ent_fork = entity.clone();

            let sid_retry = session.id.clone();
            let eid_retry = real_user_eid.unwrap_or_default();
            let ut_retry = user_text_for_turn;
            let uimg_retry = user_images_for_turn;
            let ent_retry = entity.clone();

            let ts_label_opt = (!is_live_turn)
                .then(|| {
                    turn.assistants
                        .last()
                        .map(|a| a.timestamp_ms)
                        .filter(|&ts| ts > 0)
                        .and_then(format_timestamp_hhmm)
                })
                .flatten();

            let copy_icon_id = SharedString::from(format!("assistant-copy-btn-{turn_key}"));
            let left_btns = div()
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .child(icon_action_24_element(
                    copy_icon_id.clone(),
                    "复制回答",
                    motion::animated_copy_icon(
                        copy_icon_id,
                        is_copied,
                        icon::SM,
                        if is_copied {
                            palette.status_success
                        } else {
                            palette.text_secondary
                        },
                        window,
                        cx,
                    ),
                    is_live_turn,
                    palette,
                    window,
                    cx,
                    move |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        ent_copy.update(cx, |this, cx| {
                            this.record_copied(copy_id_click.clone(), "已复制回答内容", cx);
                        });
                    },
                ))
                .when(effective_error.is_none(), |btns| {
                    btns.child(icon_action_24(
                        format!("assistant-fork-btn-{turn_key}"),
                        "分支会话",
                        IconName::GitFork,
                        palette.text_secondary,
                        fork_disabled,
                        palette,
                        window,
                        cx,
                        move |_, cx| {
                            let s = sid_fork.clone();
                            let e = fork_eid.clone();
                            ent_fork.update(cx, |this, cx| {
                                this.fork_from_entry(s, e, cx);
                            });
                        },
                    ))
                })
                .child(icon_action_24(
                    format!("assistant-retry-btn-{turn_key}"),
                    "重新生成",
                    IconName::RotateCcw,
                    palette.text_secondary,
                    retry_disabled,
                    palette,
                    window,
                    cx,
                    move |_, cx| {
                        let s = sid_retry.clone();
                        let e = eid_retry.clone();
                        let t = ut_retry.clone();
                        let im = uimg_retry.clone();
                        ent_retry.update(cx, |this, cx| {
                            this.retry_user_turn(s, e, t, im, cx);
                        });
                    },
                ));

            let assistant_actions = div()
                .id(SharedString::from(format!("assistant-actions-{turn_key}")))
                .test_support()
                .w_full()
                .h(height::COMPACT)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::COMPONENT)
                .child(left_btns)
                .children(ts_label_opt.map(|hhmm| {
                    apply_scale(div(), scale::UI)
                        .font_features(motion::tabular_nums_features())
                        .text_color(palette.text_secondary)
                        .child(cjk_inline_label(hhmm))
                }));

            assistant_actions.into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_process_part(
        &mut self,
        turn_key: &str,
        seg_key: &str,
        part_idx: usize,
        is_trailing_live_part: bool,
        tp: &TurnPart,
        tool_results: &ToolResults,
        messages_generation: u64,
        live: bool,
        reduce_motion: bool,
        running_light_allowed: bool,
        started_at: Instant,
        mono_family: SharedString,
        markdown_style: &TextViewStyle,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        match &tp.part {
            ConversationPart::Thinking(t) => {
                let think_key = format!("{seg_key}:think:{part_idx}");
                let open = self.expanded_thinking.contains(&think_key);
                let ent_th = entity.clone();
                let k_th = think_key.clone();
                let thinking_live = live && tp.is_final_entry && is_trailing_live_part;
                let think_label = if thinking_live {
                    "正在思考"
                } else {
                    "已思考"
                };

                let think_hdr_id = SharedString::from(format!("thinking-hdr-{think_key}"));
                let (think_hovered, think_hs) = motion::PointerFlag::keyed(
                    SharedString::from(format!("hover-think-hdr-{think_key}")),
                    window,
                    cx,
                );
                let think_hover_t = motion::animated_state_progress(
                    format!("think-hdr-hover-{think_key}"),
                    think_hovered,
                    window,
                    cx,
                );
                let think_fg =
                    motion::lerp_hsla(palette.text_secondary, palette.text_primary, think_hover_t);
                let think_title_el = motion::animated_status_label(
                    format!("think-status-{think_key}"),
                    think_label,
                    thinking_live && running_light_allowed,
                    started_at,
                    think_fg,
                    palette.text_primary,
                    scale::UI,
                    window,
                    cx,
                );
                // Collapsed: `"已思考"` / `"正在思考"` + `gap(8px)` + `14px` arrow; hover brightens text without bg block
                let hdr = apply_scale(div(), scale::UI)
                    .id(think_hdr_id.clone())
                    .test_support()
                    .a11y_toggle_button(think_hdr_id, think_label, open)
                    .h(height::INLINE)
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .text_color(think_fg)
                    .on_hover(move |active, w, cx| {
                        if *active {
                            motion::PointerFlag::enter(&think_hs, w, cx);
                        } else {
                            motion::PointerFlag::set(&think_hs, false, cx);
                        }
                    })
                    .on_click(move |_, _, cx| {
                        let k = k_th.clone();
                        ent_th.update(cx, |this, cx| {
                            this.auto_follow_bottom = false;
                            if !this.expanded_thinking.remove(&k) {
                                this.expanded_thinking.insert(k);
                            }
                            cx.notify();
                        });
                    })
                    .child(think_title_el)
                    .child(motion::animated_chevron(
                        format!("thinking-hdr-{think_key}"),
                        open,
                        false,
                        px(14.0),
                        think_fg,
                        window,
                        cx,
                    ));

                let mut col = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::TIGHT)
                    .child(hdr);
                if let Some(animated_think) = motion::animated_collapse_with_exit(
                    format!("thinking-body-collapse-{think_key}"),
                    open,
                    window,
                    cx,
                    |interactive, window, cx| {
                        let content = if t.redacted && t.thinking.trim().is_empty() {
                            "思考内容已按模型策略省略。".to_owned()
                        } else {
                            t.thinking.clone()
                        };
                        if !interactive {
                            return render_copyable_text_block_inert(
                                content,
                                false,
                                mono_family,
                                palette,
                            )
                            .into_any_element();
                        }
                        let blk_id = SharedString::from(format!("thinking-body-{think_key}"));
                        let copied = self.copy_tracker.is_copied(blk_id.as_ref());
                        render_copyable_text_block(
                            blk_id,
                            content,
                            false,
                            mono_family,
                            copied,
                            palette,
                            |this, cid, _, cx| {
                                this.record_copied(cid, "已复制思考内容", cx);
                            },
                            window,
                            cx,
                        )
                        .into_any_element()
                    },
                ) {
                    col = col.child(animated_think);
                }
                col.into_any_element()
            }
            ConversationPart::Text(txt) => {
                let stream_key = format!("proc:{turn_key}:{seg_key}:{part_idx}");
                let md_entity = self.markdown_store.sync_entry(&stream_key, txt, cx);
                super::markdown_view::render_assistant_markdown_with_copy_notice(
                    &md_entity,
                    live && tp.is_final_entry,
                    reduce_motion,
                    palette,
                    markdown_style.clone(),
                    Some(Self::markdown_code_copied_callback(entity)),
                )
                .into_any_element()
            }
            ConversationPart::Tools(calls) => {
                if calls.len() <= 1 {
                    let mut group_col = div().w_full().flex().flex_col().gap(space::TIGHT);
                    for call in calls {
                        group_col = group_col.child(self.render_normal_tool_row(
                            call,
                            tool_results.for_normal(&tp.entry_key, call),
                            messages_generation,
                            live,
                            running_light_allowed,
                            started_at,
                            mono_family.clone(),
                            palette,
                            entity,
                            window,
                            cx,
                        ));
                    }
                    group_col.into_any_element()
                } else {
                    self.render_collapsed_tool_group(
                        calls,
                        (tool_results, &tp.entry_key),
                        messages_generation,
                        live,
                        running_light_allowed,
                        started_at,
                        mono_family,
                        palette,
                        entity,
                        window,
                        cx,
                    )
                }
            }
            _ => div().into_any_element(),
        }
    }

    fn summarize_tool_group_status(
        &self,
        calls: &[ToolCallPart],
        (tool_results, entry_id): (&ToolResults, &str),
        result_revision: u64,
        live: bool,
        palette: &DesktopPalette,
    ) -> (IconName, gpui_kit::Hsla, &'static str, bool) {
        let mut all_finished = true;
        let mut any_failed = false;
        let mut any_degraded = false;
        for call in calls {
            let Some(res_val) = tool_results.for_normal(entry_id, call) else {
                all_finished = false;
                continue;
            };
            if res_val
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                any_failed = true;
                continue;
            }
            let status = self.normal_tool_view(call, res_val, result_revision).status;
            match status {
                cst_client::tool_presenter::CardStatus::Error => any_failed = true,
                cst_client::tool_presenter::CardStatus::Degraded => any_degraded = true,
                cst_client::tool_presenter::CardStatus::Success => {}
            }
        }

        if !all_finished {
            if live {
                (
                    IconName::LoaderCircle,
                    palette.accent_ink,
                    "正在调用多个工具…",
                    true,
                )
            } else {
                (
                    IconName::TriangleAlert,
                    palette.status_warning,
                    "检查未完成",
                    false,
                )
            }
        } else if any_failed {
            (
                IconName::CircleAlert,
                palette.status_danger,
                "部分检查失败",
                false,
            )
        } else if any_degraded {
            (
                IconName::TriangleAlert,
                palette.status_warning,
                "检查返回部分结果",
                false,
            )
        } else {
            (
                IconName::CircleCheck,
                palette.status_success,
                "已完成检查",
                false,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_collapsed_tool_group(
        &mut self,
        calls: &[ToolCallPart],
        (tool_results, entry_id): (&ToolResults, &str),
        messages_generation: u64,
        live: bool,
        running_light_allowed: bool,
        started_at: Instant,
        mono_family: SharedString,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let first_id = &calls[0].id;
        let group_key = format!("tool-group-{first_id}");
        let is_open = self.expanded_tool_groups.contains(&group_key);
        let (status_icon, status_color, status_title, is_running) = self
            .summarize_tool_group_status(
                calls,
                (tool_results, entry_id),
                messages_generation,
                live,
                palette,
            );
        let count_suffix = format!(" · {} 次工具调用", calls.len());
        let full_label = format!("{status_title}{count_suffix}");

        let hdr_id = SharedString::from(format!("tool-group-hdr-{first_id}"));
        let (hdr_hovered, hdr_hs) =
            motion::PointerFlag::keyed(format!("hover-tool-group-hdr-{first_id}"), window, cx);
        let hdr_hover_t = motion::animated_state_progress(
            format!("tool-group-hdr-{first_id}"),
            hdr_hovered,
            window,
            cx,
        );
        let hdr_fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, hdr_hover_t);

        let status_icon_el = if is_running {
            motion::animated_spinner(
                format!("tool-group-spin-{first_id}"),
                px(16.0),
                status_color,
                running_light_allowed,
                window,
                cx,
            )
            .into_any_element()
        } else {
            Icon::new(status_icon)
                .size(px(16.0))
                .text_color(status_color)
                .into_any_element()
        };

        let title_el = motion::animated_status_label(
            format!("tool-group-status-{group_key}"),
            full_label.clone(),
            is_running && running_light_allowed,
            started_at,
            hdr_fg,
            palette.text_primary,
            scale::UI,
            window,
            cx,
        );

        let ent_toggle = entity.clone();
        let key_toggle = group_key.clone();
        let ent_key = entity.clone();
        let key_kbd = group_key.clone();
        let group_focus = self
            .tool_group_focus_handles
            .entry(group_key.clone())
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let header_row = apply_scale(div(), scale::UI)
            .id(hdr_id.clone())
            .test_support()
            .track_focus(&group_focus)
            .a11y_toggle_button(hdr_id, full_label, is_open)
            .w_full()
            .h(height::COMPACT)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .text_color(hdr_fg)
            .on_hover(move |active, w, cx| {
                if *active {
                    motion::PointerFlag::enter(&hdr_hs, w, cx);
                } else {
                    motion::PointerFlag::set(&hdr_hs, false, cx);
                }
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers == gpui::Modifiers::default()
                    && !event.is_held
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                {
                    cx.stop_propagation();
                    let k = key_kbd.clone();
                    ent_key.update(cx, |this, cx| {
                        this.auto_follow_bottom = false;
                        if !this.expanded_tool_groups.remove(&k) {
                            this.expanded_tool_groups.insert(k);
                        }
                        cx.notify();
                    });
                }
            })
            .on_click(move |_, _, cx| {
                let k = key_toggle.clone();
                ent_toggle.update(cx, |this, cx| {
                    this.auto_follow_bottom = false;
                    if !this.expanded_tool_groups.remove(&k) {
                        this.expanded_tool_groups.insert(k);
                    }
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .min_w_0()
                    .child(status_icon_el)
                    .child(title_el),
            )
            .child(motion::animated_chevron(
                format!("tool-group-{first_id}"),
                is_open,
                false,
                px(16.0),
                hdr_fg,
                window,
                cx,
            ));

        let mut shell = div()
            .id(SharedString::from(format!("tool-group-{first_id}")))
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .child(header_row);

        if let Some(animated_body) = motion::animated_collapse_with_exit(
            format!("tool-group-body-{first_id}"),
            is_open,
            window,
            cx,
            |interactive, window, cx| {
                let mut children_col = div().flex_1().min_w_0().flex().flex_col().gap(space::TIGHT);
                if interactive {
                    for call in calls {
                        children_col = children_col.child(self.render_normal_tool_row(
                            call,
                            tool_results.for_normal(entry_id, call),
                            messages_generation,
                            live,
                            running_light_allowed,
                            started_at,
                            mono_family.clone(),
                            palette,
                            entity,
                            window,
                            cx,
                        ));
                    }
                } else {
                    for call in calls {
                        children_col = children_col.child(self.render_normal_tool_row_inert_item(
                            call,
                            tool_results.for_normal(entry_id, call),
                            messages_generation,
                            live,
                            mono_family.clone(),
                            palette,
                        ));
                    }
                }

                // `16px` rail + `8px` gap = exact `24px` indent (`DESIGN.md` & `9.desktop.md`).
                let guide_rail = div()
                    .w(px(16.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .pt(px(2.0))
                    .pb(px(4.0))
                    .child(
                        div()
                            .w(px(2.0))
                            .h_full()
                            .rounded(radius::FULL)
                            .bg(palette.border_subtle),
                    );

                div()
                    .w_full()
                    .pt(space::TIGHT)
                    .flex()
                    .gap(space::INLINE)
                    .child(guide_rail)
                    .child(children_col)
                    .into_any_element()
            },
        ) {
            shell = shell.child(animated_body);
        }

        shell.into_any_element()
    }

    fn render_normal_tool_row_inert_item(
        &self,
        call: &ToolCallPart,
        tool_result_val: Option<&Value>,
        result_revision: u64,
        live: bool,
        mono_family: SharedString,
        palette: &DesktopPalette,
    ) -> gpui_kit::AnyElement {
        let duration_ms = tool_result_val
            .and_then(|v| {
                v.get("durationMs")
                    .or_else(|| v.get("details").and_then(|d| d.get("durationMs")))
                    .or_else(|| v.get("details").and_then(|d| d.get("elapsedMs")))
            })
            .and_then(Value::as_u64);
        let is_err = tool_result_val
            .and_then(|v| v.get("isError"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let standalone = is_standalone_tool(call, tool_result_val);
        let is_expanded = self
            .tool_card_expansion
            .get(&format!("tool-card-{}", call.id))
            .copied()
            .unwrap_or(standalone);
        let is_raw_expanded = self
            .expanded_tool_raw
            .contains(&format!("tool-raw-{}", call.id));
        let card_view = if is_expanded {
            tool_result_val.map(|result| self.normal_tool_view(call, result, result_revision))
        } else {
            None
        };
        render_normal_tool_row_inert(
            &call.name,
            Some(&call.arguments),
            card_view.as_deref(),
            duration_ms,
            tool_result_val.is_some(),
            is_err,
            live,
            is_expanded,
            is_raw_expanded,
            mono_family,
            palette,
        )
    }
}

impl Render for MessageListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let transparency_enabled = theme_global.transparency_enabled;
        let scale_factor = window.scale_factor();
        let mono_family = theme_global.mono_font_family;
        let reduce_motion = cx.reduce_motion();

        let snap = self.client.snapshot();
        let Some(ref sid) = self.session_id.clone() else {
            self.live_elapsed_timer_task = None;
            return div().size_full().into_any_element();
        };

        let (outbox_items, optimistic_working_started_ms) = self.client.with_outbox(|ob| {
            (
                ob.session_items(sid).to_vec(),
                ob.optimistic_turn_started_ms(sid),
            )
        });
        let running_light_allowed = !reduce_motion
            && snap.channel_mode != cst_client::ChannelModeDto::WebActive
            && !crate::background::has_active_hardware_diagnostic(&snap);

        let Some(session) = snap.loaded_sessions.get(sid).cloned() else {
            self.grouped_turn_cache = None;
            self.prepared_session_cache = None;
            // Session data was not ready immediately; animate once it finishes loading.
            self.suppress_immediate_reveal = false;
            self.retain_seen_secret_inputs(false, cx);
            if outbox_items.is_empty() && optimistic_working_started_ms.is_none() {
                self.live_elapsed_timer_task = None;
                return div()
                    .id("message-list-loading")
                    .size_full()
                    .into_any_element();
            }
            let show_optimistic_row = if let Some(started_ms) = optimistic_working_started_ms {
                let prev = self
                    .working_wait_gate
                    .as_ref()
                    .filter(|(s, _, _)| s == sid)
                    .map(|(_, _, st)| *st);
                let gate = advance_working_wait_gate(prev, started_ms, now_epoch_ms(), false);
                if prev.is_none() && matches!(gate, WorkingWaitGateState::Pending { .. }) {
                    self.live_elapsed_timer_task = None;
                }
                self.working_wait_gate = Some((sid.clone(), None, gate));
                gate == WorkingWaitGateState::Shown
            } else {
                self.working_wait_gate = None;
                self.active_working_enter_key = None;
                false
            };
            self.ensure_live_elapsed_timer(optimistic_working_started_ms.is_some(), window, cx);
            let entity = cx.entity();
            let mut col = div()
                .w_full()
                .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                .mx_auto()
                .flex()
                .flex_col();
            for item in &outbox_items {
                self.animated_outbox_ids
                    .insert(item.client_message_id.clone());
                col =
                    col.child(div().w_full().pt(space::GROUP).child(
                        self.render_outbox_bubble(sid, item, &palette, &entity, window, cx),
                    ));
            }
            if show_optimistic_row && let Some(started_ms) = optimistic_working_started_ms {
                col = col.child(div().w_full().pt(space::SECTION).child(
                    self.render_optimistic_working_row(
                        sid,
                        started_ms,
                        running_light_allowed,
                        &palette,
                        window,
                        cx,
                    ),
                ));
            }
            return div()
                .id("message-list-optimistic-loading")
                .size_full()
                .px(space::GROUP)
                .pb(space::GROUP)
                .child(col)
                .into_any_element();
        };
        if session.running && self.inline_edit.is_some() {
            self.inline_edit = None;
            self.bubble_morph_turn = None;
        }

        if self.revealed_session_id.as_deref() != Some(sid.as_str()) {
            self.revealed_session_id = Some(sid.clone());
            if self.suppress_immediate_reveal {
                self.suppress_immediate_reveal = false;
                self.content_reveal.clear();
            } else {
                self.content_reveal
                    .start(std::time::Duration::from_millis(180), 6.0, 0.01, cx);
            }
        }
        let (reveal_op, reveal_dy) = self.content_reveal.sample(window, cx);

        let revision_changed = session.revision != self.last_observed_revision;
        if revision_changed {
            self.last_observed_revision = session.revision;
        }
        let current_last_entry_id = session
            .entries
            .last()
            .and_then(|e| e.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(ref prev_id) = self.last_observed_leaf_id
            && Some(prev_id.as_str()) != current_last_entry_id.as_deref()
            && !session
                .entries
                .iter()
                .any(|e| e.get("id").and_then(Value::as_str) == Some(prev_id.as_str()))
        {
            // Branch rewind or sibling switch: drop transient per-step UI state from the old branch.
            self.runbook_confirming_order.clear();
            self.runbook_pending_steps.clear();
            self.runbook_expanded_outputs.clear();
            self.runbook_play_focuses.clear();
            self.exported_runbooks.clear();
        }
        if current_last_entry_id.is_some() {
            self.last_observed_leaf_id = current_last_entry_id;
        }

        // Cache prepared turns (grouping + split_turn + segments) across animation frames AND
        // incremental streaming deltas so 60-120fps frames skip cloning and reparsing history.
        let prepared = prepare_session_turns(
            &mut self.grouped_turn_cache,
            &mut self.next_messages_generation,
            &mut self.prepared_session_cache,
            &session,
        );
        let turns = &prepared.turns;
        for item in &outbox_items {
            self.animated_outbox_ids
                .insert(item.client_message_id.clone());
        }
        if !session.running && optimistic_working_started_ms.is_none() {
            self.active_working_enter_key = None;
            self.working_wait_gate = None;
        }
        if self.entrance_seeded_session_id.as_deref() != Some(sid.as_str()) {
            self.entrance_seeded_session_id = Some(sid.clone());
            self.known_user_keys.clear();
            let is_first_turn = self
                .pending_first_turn_session_id
                .take_if(|pending| pending == sid)
                .is_some();
            if !is_first_turn {
                for (idx, pt) in turns.iter().enumerate() {
                    if let Some(ref user_entry) = pt.turn.user {
                        let msg_json = user_entry.raw.get("message").unwrap_or(&user_entry.raw);
                        let cmid = msg_json.get("clientMessageId").and_then(Value::as_str);
                        if !cmid.is_some_and(|cid| self.animated_outbox_ids.contains(cid)) {
                            self.known_user_keys.insert(turn_stable_key(&pt.turn, idx));
                        }
                    }
                }
            }
        }
        let tool_results = prepared.tool_results.as_ref();
        let messages_generation = prepared.messages_generation;

        // Resolve search-hit locate target: expand turn window + collapsed groups, scroll into view,
        // and drive the smooth 1.3s hold + 500ms ease-out highlight fade (`pPhYS` / `vnuGq`).
        let mut active_locate: Option<(usize, String, String, f32)> = None;
        let mut pending_scroll = None;
        let mut schedule_locate_timers = false;
        let mut clear_expired_locate = false;

        if let Some(ref mut lh) = self.locate_highlight
            && lh.session_id == session.id
            && let Some(target) = find_locate_target(&session, turns, &lh.entry_id)
        {
            let total_turns = turns.len();
            let required_limit = total_turns.saturating_sub(target.turn_idx);
            if required_limit > self.visible_turn_limit {
                self.visible_turn_limit = required_limit;
            }
            let target_turn = &turns[target.turn_idx].turn;
            let turn_key = target_turn
                .user
                .as_ref()
                .map(TurnEntry::stable_key)
                .or_else(|| target_turn.summary.as_ref().map(TurnEntry::stable_key))
                .or_else(|| target_turn.compaction.as_ref().map(TurnEntry::stable_key))
                .or_else(|| target_turn.assistants.first().map(TurnEntry::stable_key))
                .unwrap_or_else(|| format!("idx-{}", target.turn_idx));
            if matches!(target.row, MessageListRowKind::TurnCompaction { .. }) {
                self.expanded_compactions
                    .insert(format!("compaction:{turn_key}"));
            }
            if matches!(target.row, MessageListRowKind::TurnSummary { .. }) {
                self.expanded_summaries
                    .insert(format!("summary:{turn_key}"));
            }
            if let Some(anchor) = target.segment_anchor {
                self.segment_expansion_overrides
                    .insert((turn_key, anchor), true);
            }
            if let Some(ref tcid) = target.tool_call_id {
                self.tool_card_expansion
                    .insert(format!("tool-card-{tcid}"), true);
                for segment in &turns[target.turn_idx].segments {
                    for tp in &segment.parts {
                        if let ConversationPart::Tools(calls) = &tp.part
                            && calls.len() >= 2
                            && calls.iter().any(|c| c.id == *tcid)
                        {
                            self.expanded_tool_groups
                                .insert(format!("tool-group-{}", calls[0].id));
                        }
                    }
                }
            }

            let now = cx.background_executor().now();
            let started = *lh.started_at.get_or_insert_with(|| {
                schedule_locate_timers = true;
                now
            });
            if !lh.scroll_applied {
                if let Some((group, page)) = target.codemode_page {
                    self.codemode_selected_index.insert(group.clone(), page);
                    self.codemode_pinned_groups.insert(group);
                }
                self.auto_follow_bottom = false;
                pending_scroll = Some((target.turn_idx, target.row));
            }
            let elapsed_ms = now.saturating_duration_since(started).as_secs_f32() * 1000.0;
            if elapsed_ms >= LOCATE_TOTAL_MS as f32 {
                clear_expired_locate = true;
            } else {
                let alpha = if reduce_motion || elapsed_ms <= LOCATE_HOLD_MS {
                    1.0
                } else {
                    let t = ((elapsed_ms - LOCATE_HOLD_MS) / LOCATE_FADE_MS).clamp(0.0, 1.0);
                    window.request_animation_frame();
                    1.0 - motion::ease_out()(t)
                };
                active_locate = Some((
                    target.turn_idx,
                    lh.entry_id.clone(),
                    lh.query.clone(),
                    alpha,
                ));
            }
        }
        if clear_expired_locate {
            self.locate_highlight = None;
            self.locate_clear_task = None;
        } else if schedule_locate_timers {
            let hold_ms = LOCATE_HOLD_MS as u64;
            let fade_ms = LOCATE_FADE_MS as u64;
            self.locate_clear_task = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(hold_ms))
                    .await;
                let _ = weak.update(cx, |_, cx| cx.notify());
                cx.background_executor()
                    .timer(Duration::from_millis(fade_ms + 40))
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    this.locate_highlight = None;
                    this.locate_clear_task = None;
                    cx.notify();
                });
            }));
        }

        let live_turn_idx = active_prepared_turn_index(turns, session.running);
        let live_turn_key = live_turn_idx.map(|idx| turn_stable_key(&turns[idx].turn, idx));
        let live_has_arrived_content =
            live_turn_idx
                .and_then(|idx| turns.get(idx))
                .is_some_and(|pt| {
                    let Some(ref split) = pt.split else {
                        return false;
                    };
                    !split.final_text.trim().is_empty()
                        || pt.segments.iter().any(|seg| !seg.parts.is_empty())
                        || split.assistant_error.is_some()
                        || split.was_aborted
                        || split.was_steered
                        || session.auto_retry.is_some()
                });
        let active_turn_start_ms = if live_turn_idx.is_some() {
            session
                .active_turn_started_ms
                .or(optimistic_working_started_ms)
                .or_else(|| Some(now_epoch_ms()))
        } else if !session.running {
            optimistic_working_started_ms
        } else {
            None
        };
        let show_waiting_row = if let Some(start_ms) = active_turn_start_ms {
            let same_turn = self
                .working_wait_gate
                .as_ref()
                .is_some_and(|(s, prev_k, _)| {
                    s == &session.id
                        && (prev_k.is_none() || prev_k.as_deref() == live_turn_key.as_deref())
                });
            let (prev_k, prev_state) = if same_turn {
                self.working_wait_gate
                    .as_ref()
                    .map(|(_, k, st)| (k.clone(), Some(*st)))
                    .unwrap_or((None, None))
            } else {
                if self.working_wait_gate.is_some() {
                    self.active_working_enter_key = None;
                    self.live_elapsed_timer_task = None;
                }
                (None, None)
            };
            let next_state = advance_working_wait_gate(
                prev_state,
                start_ms,
                now_epoch_ms(),
                live_has_arrived_content,
            );
            if prev_state.is_none() && matches!(next_state, WorkingWaitGateState::Pending { .. }) {
                self.live_elapsed_timer_task = None;
            }
            self.working_wait_gate =
                Some((session.id.clone(), live_turn_key.or(prev_k), next_state));
            next_state == WorkingWaitGateState::Shown
        } else {
            self.working_wait_gate = None;
            self.active_working_enter_key = None;
            false
        };
        let has_running_runbook = session
            .runbook_executions
            .iter()
            .any(|e| e.status == "running");
        let show_optimistic_working = !session.running && optimistic_working_started_ms.is_some();
        let is_branch_summarizing = self.branch_summarizing_sessions.contains(&session.id);
        self.ensure_live_elapsed_timer(
            live_turn_idx.is_some()
                || show_optimistic_working
                || has_running_runbook
                || is_branch_summarizing,
            window,
            cx,
        );

        let markdown_style = build_markdown_style(&palette);

        // Tail sliding window (`DEFAULT_VISIBLE_TURN_WINDOW = 30`)
        let total_turns = turns.len();
        let window_start = total_turns.saturating_sub(self.visible_turn_limit);
        let hidden_earlier_count = window_start;

        self.retain_active_secret_inputs(&session, tool_results, cx);

        let rows = self.build_virtual_rows(
            &session,
            turns,
            tool_results,
            messages_generation,
            window_start,
            hidden_earlier_count,
            live_turn_idx,
            active_locate.as_ref(),
            &outbox_items,
            optimistic_working_started_ms,
            show_waiting_row,
        );
        let list_session_changed = sync_virtual_list_state(
            &self.list_state,
            &mut self.last_list_session_id,
            &mut self.last_row_fingerprints,
            &session.id,
            &rows,
        );

        if self.auto_follow_bottom
            && (list_session_changed
                || revision_changed
                || live_turn_idx.is_some()
                || show_optimistic_working
                || !outbox_items.is_empty()
                || self.markdown_store.has_pending_drain())
        {
            self.list_state.scroll_to_end();
        }

        if let Some((turn_idx, kind)) = pending_scroll
            && let Some(row_idx) = rows
                .iter()
                .position(|row| row.kind == kind)
                .or_else(|| rows.iter().position(|row| row.turn_idx == Some(turn_idx)))
            && let Some(locate) = self.locate_highlight.as_mut()
        {
            // Unmeasured rows have zero height after a session switch. Seek by index
            // first, then verify the measured row against the viewport on the next frame.
            let viewport = self.list_state.viewport_bounds();
            let visible = self
                .list_state
                .bounds_for_item(row_idx)
                .is_some_and(|bounds| {
                    bounds.top() >= viewport.top()
                        && bounds.top() < viewport.bottom()
                        && (bounds.bottom() <= viewport.bottom() || bounds.top() == viewport.top())
                });
            if !visible {
                self.list_state.scroll_to(ListOffset {
                    item_ix: row_idx,
                    offset_in_item: px(0.),
                });
            }
            locate.scroll_applied = visible || !schedule_locate_timers;
            if !locate.scroll_applied {
                window.request_animation_frame();
            }
        }

        let entity = cx.entity();
        let remaining_below_px = list_remaining_below_px(&self.list_state);
        let viewport_bounds = self.list_state.viewport_bounds();
        let viewport_ready = f32::from(viewport_bounds.size.height) > 1.0;
        let viewport_w = f32::from(viewport_bounds.size.width);
        let show_scroll_bottom_btn = !self.auto_follow_bottom
            && match remaining_below_px {
                Some(rem) => rem > 36.0,
                None => viewport_ready && !rows.is_empty(),
            };

        #[cfg(feature = "test-support")]
        if crate::ux_probe::is_enabled() {
            crate::ux_probe::record_scroll(
                f32::from(self.list_state.scroll_px_offset_for_scrollbar().y),
                f32::from(self.list_state.max_offset_for_scrollbar().y),
                self.auto_follow_bottom,
                show_scroll_bottom_btn,
            );
        }

        let render_ctx = Rc::new(VirtualRenderContext {
            session,
            prepared,
            rows,
            outbox_items,
            live_turn_idx,
            active_locate,
            mono_family,
            markdown_style,
            reduce_motion,
            running_light_allowed,
            transparency_enabled,
            scale_factor,
            viewport_w,
            palette,
            reveal_dy,
            reveal_op,
            entity: entity.clone(),
        });

        let list_el = gpui::list(self.list_state.clone(), move |ix, window, cx| {
            let Some(row) = render_ctx.rows.get(ix) else {
                return div().into_any_element();
            };
            let ent = render_ctx.entity.clone();
            ent.update(cx, |this, cx| {
                this.render_virtual_row(row, &render_ctx, window, cx)
            })
        })
        .size_full();

        let scroll_area = div()
            .id("session-message-scroll-area")
            .size_full()
            .child(list_el);

        let ent_wheel = entity.clone();
        let ent_settle = entity.clone();
        let smooth_scroll_area = smooth_wheel_list(
            &self.list_state,
            &self.smooth_scroll,
            reduce_motion,
            scroll_area,
        )
        .on_wheel(move |ev, _, cx| {
            ent_wheel.update(cx, |this, cx| this.handle_smooth_wheel_event(ev, cx));
        })
        .on_settle(move |settle, _, cx| {
            ent_settle.update(cx, |this, cx| {
                this.handle_smooth_wheel_settle(settle, cx);
            });
        });

        let mut outer = div()
            .id("session-message-list-viewport")
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .child(smooth_scroll_area);
        #[cfg(feature = "test-support")]
        {
            if let Some(layer) = crate::ux_probe::bounds_probe_layer("scroll_area", None) {
                outer = outer.child(layer);
            }
            if let Some(layer) = crate::ux_probe::bounds_probe_layer("message_col", None) {
                outer = outer.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(px(0.0))
                        .px(space::GROUP)
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                                .mx_auto()
                                .h(px(0.0))
                                .child(layer),
                        ),
                );
            }
        }

        let scroll_btn_progress = motion::surface_presence(
            "scroll-to-bottom-presence",
            show_scroll_bottom_btn,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        if show_scroll_bottom_btn || scroll_btn_progress > 0.001 {
            let ent_btm = entity.clone();
            let scale_factor = window.scale_factor();
            let (btn_pressed, press_state) =
                motion::icon_press_state("scroll-to-bottom-btn", window, cx);
            let (btn_hovered, btn_hs) =
                motion::PointerFlag::keyed("hover-scroll-to-bottom-btn", window, cx);
            let hover_t = motion::animated_state_progress(
                "scroll-to-bottom-hover",
                show_scroll_bottom_btn && btn_hovered,
                window,
                cx,
            );
            let press_t = motion::animated_press_progress(
                "scroll-to-bottom-press",
                show_scroll_bottom_btn && btn_pressed,
                window,
                cx,
            );
            let pill_fg = motion::lerp_hsla(
                palette.text_primary,
                palette.text_primary,
                (hover_t + press_t).clamp(0.0, 1.0),
            );
            let pill = render_frosted_surface(
                if show_scroll_bottom_btn {
                    "scroll-to-bottom-btn"
                } else {
                    "scroll-to-bottom-btn-exit"
                },
                FrostedGlassSpec::popover(&palette).with_opacity(scroll_btn_progress),
                palette.bg_glass,
                transparency_enabled,
                scale_factor,
            )
            .h(height::FIELD)
            .px(space::SECTION)
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_hairline)
            .opacity(0.01 + 0.99 * scroll_btn_progress)
            .mb(px(motion::snap_device_px(
                -8.0 * (1.0 - scroll_btn_progress),
                scale_factor,
            )))
            .flex()
            .items_center()
            .gap(space::INLINE)
            .child(motion::animated_icon_press(
                "scroll-to-bottom-btn",
                show_scroll_bottom_btn && btn_pressed,
                Icon::new(IconName::ArrowDown)
                    .size(icon::MD)
                    .text_color(pill_fg),
                window,
                cx,
            ))
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .text_color(pill_fg)
                    .child(cjk_inline_label("回到底部")),
            );
            let pill = if show_scroll_bottom_btn {
                pill.test_support()
                    .a11y_button("scroll-to-bottom-btn", "回到底部")
                    .hover(|s| s.bg(palette.bg_item_hover))
                    .active(|s| s.bg(palette.bg_active_press))
                    .on_hover(move |active, w, cx| {
                        if *active {
                            motion::PointerFlag::enter(&btn_hs, w, cx);
                        } else {
                            motion::PointerFlag::set(&btn_hs, false, cx);
                        }
                    })
                    .on_icon_press(press_state)
                    .on_click(move |_, w, cx| {
                        ent_btm.update(cx, |this, cx| {
                            this.smooth_scroll_to_bottom(w, cx);
                        });
                    })
                    .into_any_element()
            } else {
                pill.into_any_element()
            };
            outer = outer.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(space::SECTION)
                    .flex()
                    .justify_center()
                    .child(pill),
            );
        }

        outer.into_any_element()
    }
}

impl MessageListView {
    #[allow(clippy::too_many_arguments)]
    fn render_process_part_inert(
        &mut self,
        turn_key: &str,
        seg_key: &str,
        part_idx: usize,
        tp: &TurnPart,
        tool_results: &ToolResults,
        result_revision: u64,
        live: bool,
        mono_family: SharedString,
        markdown_style: &TextViewStyle,
        palette: &DesktopPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match &tp.part {
            ConversationPart::Thinking(t) => {
                let think_key = format!("{seg_key}:think:{part_idx}");
                let open = self.expanded_thinking.contains(&think_key);
                let hdr = apply_scale(div(), scale::UI)
                    .h(height::INLINE)
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .text_color(palette.text_secondary)
                    .child(cjk_inline_label("已思考"))
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(14.0))
                        .text_color(palette.text_secondary),
                    );
                if open {
                    let content = if t.redacted && t.thinking.trim().is_empty() {
                        "思考内容已按模型策略省略。".to_owned()
                    } else {
                        t.thinking.clone()
                    };
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::TIGHT)
                        .child(hdr)
                        .child(render_copyable_text_block_inert(
                            content,
                            false,
                            mono_family,
                            palette,
                        ))
                        .into_any_element()
                } else {
                    hdr.into_any_element()
                }
            }
            ConversationPart::Text(txt) => {
                let stream_key = format!("proc:{turn_key}:{seg_key}:{part_idx}");
                let md_entity = self.markdown_store.sync_entry(&stream_key, txt, cx);
                super::markdown_view::render_assistant_markdown_inert(
                    &md_entity,
                    palette,
                    markdown_style.clone(),
                )
                .into_any_element()
            }
            ConversationPart::Tools(calls) => {
                if calls.len() <= 1 {
                    let mut group_col = div().w_full().flex().flex_col().gap(space::TIGHT);
                    for call in calls {
                        group_col = group_col.child(self.render_normal_tool_row_inert_item(
                            call,
                            tool_results.for_normal(&tp.entry_key, call),
                            result_revision,
                            live,
                            mono_family.clone(),
                            palette,
                        ));
                    }
                    group_col.into_any_element()
                } else {
                    let first_id = &calls[0].id;
                    let group_key = format!("tool-group-{first_id}");
                    let is_open = self.expanded_tool_groups.contains(&group_key);
                    let (status_icon, status_color, status_title, _) = self
                        .summarize_tool_group_status(
                            calls,
                            (tool_results, &tp.entry_key),
                            result_revision,
                            live,
                            palette,
                        );
                    let full_label = format!("{status_title} · {} 次工具调用", calls.len());
                    let header_row = apply_scale(div(), scale::UI)
                        .w_full()
                        .h(height::COMPACT)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::INLINE)
                        .text_color(palette.text_secondary)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::INLINE)
                                .min_w_0()
                                .child(
                                    Icon::new(status_icon)
                                        .size(px(16.0))
                                        .text_color(status_color),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(cjk_inline_label(full_label)),
                                ),
                        )
                        .child(
                            Icon::new(if is_open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                        );

                    let mut shell = div().w_full().flex().flex_col().child(header_row);
                    if is_open {
                        let mut children_col =
                            div().flex_1().min_w_0().flex().flex_col().gap(space::TIGHT);
                        for call in calls {
                            children_col =
                                children_col.child(self.render_normal_tool_row_inert_item(
                                    call,
                                    tool_results.for_normal(&tp.entry_key, call),
                                    result_revision,
                                    live,
                                    mono_family.clone(),
                                    palette,
                                ));
                        }
                        let guide_rail = div()
                            .w(px(16.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .pt(px(2.0))
                            .pb(px(4.0))
                            .child(
                                div()
                                    .w(px(2.0))
                                    .h_full()
                                    .rounded(radius::FULL)
                                    .bg(palette.border_subtle),
                            );
                        shell = shell.child(
                            div()
                                .w_full()
                                .pt(space::TIGHT)
                                .flex()
                                .gap(space::INLINE)
                                .child(guide_rail)
                                .child(children_col),
                        );
                    }
                    shell.into_any_element()
                }
            }
            _ => div().into_any_element(),
        }
    }
}

fn inline_image_key(mime_type: &str, base64: &str) -> String {
    format!("inline:{mime_type}:{:x}", Sha256::digest(base64.as_bytes()))
}

fn format_timestamp_hhmm(ts_ms: u64) -> Option<String> {
    let dt = DateTime::from_timestamp_millis(ts_ms as i64)?;
    Some(dt.with_timezone(&Local).format("%H:%M").to_string())
}

#[allow(clippy::too_many_arguments)]
fn icon_action_24_element_with_hover(
    id: impl Into<SharedString>,
    label: &'static str,
    icon: Icon,
    hover_bg: gpui_kit::Hsla,
    disabled: bool,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let id_shared = id.into();
    if disabled {
        return div()
            .id(id_shared.clone())
            .test_support()
            .a11y_button(id_shared.clone(), label)
            .desktop_tooltip(id_shared, label)
            .w(height::INLINE)
            .h(height::INLINE)
            .rounded(radius::CONTROL)
            .opacity(0.35)
            .flex()
            .items_center()
            .justify_center()
            .child(icon);
    }

    let (pressed, press_state) = motion::icon_press_state(id_shared.as_ref(), window, cx);
    let (hovered, hs) = motion::PointerFlag::keyed(
        gpui_kit::ElementId::Name(SharedString::from(format!("hover-{id_shared}"))),
        window,
        cx,
    );
    let hover_t = motion::animated_state_progress(id_shared.clone(), hovered, window, cx);
    let press_t = motion::animated_press_progress(id_shared.clone(), pressed, window, cx);
    let bg = motion::lerp_hsla(
        motion::lerp_hsla(gpui_kit::transparent_black(), hover_bg, hover_t),
        palette.bg_active_press,
        press_t,
    );

    div()
        .id(id_shared.clone())
        .test_support()
        .a11y_button(id_shared.clone(), label)
        .desktop_tooltip_with_hover(
            SharedString::from(format!("tooltip-{id_shared}")),
            label.into(),
            false,
            Some(hs),
        )
        .w(height::INLINE)
        .h(height::INLINE)
        .rounded(radius::CONTROL)
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .on_icon_press(press_state)
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(motion::animated_icon_press(
            id_shared, pressed, icon, window, cx,
        ))
}

#[allow(clippy::too_many_arguments)]
fn icon_action_24_element(
    id: impl Into<SharedString>,
    label: &'static str,
    icon: Icon,
    disabled: bool,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_action_24_element_with_hover(
        id,
        label,
        icon,
        palette.bg_item_hover,
        disabled,
        palette,
        window,
        cx,
        on_click,
    )
}

#[allow(clippy::too_many_arguments)]
fn icon_action_24_tinted(
    id: impl Into<SharedString>,
    label: &'static str,
    icon: IconName,
    icon_color: gpui_kit::Hsla,
    hover_bg: gpui_kit::Hsla,
    disabled: bool,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_action_24_element_with_hover(
        id,
        label,
        Icon::new(icon).size(px(14.0)).text_color(icon_color),
        hover_bg,
        disabled,
        palette,
        window,
        cx,
        on_click,
    )
}

#[allow(clippy::too_many_arguments)]
fn icon_action_24(
    id: impl Into<SharedString>,
    label: &'static str,
    icon: IconName,
    icon_color: gpui_kit::Hsla,
    disabled: bool,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_action_24_tinted(
        id,
        label,
        icon,
        icon_color,
        palette.bg_item_hover,
        disabled,
        palette,
        window,
        cx,
        on_click,
    )
}

fn to_tool_call_input(call: &ToolCallPart) -> ToolCallInput {
    to_tool_call_input_with_live(call, None)
}

fn to_tool_call_input_with_live(call: &ToolCallPart, active_ev: Option<&Value>) -> ToolCallInput {
    let mut meta = ToolExecutionMeta::default();
    let mut has_meta = false;
    if let Some(exec) = call.execution.as_ref().and_then(Value::as_object) {
        meta.started_at = exec.get("startedAt").and_then(Value::as_u64);
        meta.completed_at = exec
            .get("endedAt")
            .or_else(|| exec.get("completedAt"))
            .and_then(Value::as_u64);
        meta.stage = exec.get("stage").and_then(Value::as_str).map(str::to_owned);
        meta.partial_details = exec.get("partialDetails").cloned();
        has_meta = true;
    }
    if let Some(ev) = active_ev {
        if meta.started_at.is_none() {
            meta.started_at = ev.get("startedAt").and_then(Value::as_u64).or(Some(1));
        }
        if let Some(details) = ev
            .get("partialResult")
            .and_then(|pr| pr.get("details"))
            .filter(|v| !v.is_null())
        {
            meta.partial_details = Some(details.clone());
        }
        has_meta = true;
    }
    ToolCallInput {
        id: call.id.clone(),
        name: call.name.clone(),
        arguments: call.arguments.as_object().cloned().unwrap_or_default(),
        execution: has_meta.then_some(meta),
    }
}

fn resolve_session_active_provider(client: &ClientHandle, session_id: &str) -> String {
    let draft_prov = client.with_workspace(|ws| {
        ws.draft(&DraftKey::Session(session_id.to_owned()))
            .and_then(|d| d.selected_provider.clone())
    });
    if let Some(p) = draft_prov.filter(|s| !s.is_empty()) {
        return p;
    }
    let snap = client.snapshot();
    if let Some(ref models) = snap.models {
        if let Some(ref sel) = models.selected
            && !sel.provider.is_empty()
        {
            return sel.provider.clone();
        }
        if let Some(ref def) = models.default_model
            && !def.provider.is_empty()
        {
            return def.provider.clone();
        }
    }
    "cstoa".to_owned()
}

async fn load_turn_images_into_pool(
    client: &ClientHandle,
    session_id: &str,
    parts: &[ImageContentPart],
) -> Result<Vec<cst_client::SharedImageHandle>, ClientError> {
    let pool = client.with_workspace(|ws| ws.image_pool().clone());
    let mut draft = ComposerDraft::default();
    let invalid_image = || ClientError::BadRequest {
        code: "invalid_image".into(),
        message: "无法读取历史消息的附图。".into(),
    };
    for part in parts {
        let bytes = if let Some(b64) = part.data_base64.as_deref().filter(|s| !s.is_empty()) {
            base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| invalid_image())?
        } else if let Some(id) = part.attachment_id.as_deref().filter(|s| !s.is_empty()) {
            client
                .get_session_attachment_bytes(session_id.to_owned(), id.to_owned())
                .await?
        } else {
            return Err(invalid_image());
        };
        draft.attach_image(pool.admit_image_with_context(
            bytes,
            None,
            part.env_context.clone(),
        )?)?;
    }
    Ok(draft.images)
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_images_with_a_shared_prefix_have_distinct_cache_keys() {
        let prefix = "a".repeat(32);
        assert_ne!(
            inline_image_key("image/png", &format!("{prefix}1234")),
            inline_image_key("image/png", &format!("{prefix}5678")),
        );
        let _ = inline_image_key("image/png", "aé易✋aé易✋aé易✋aé易✋");
    }

    #[test]
    fn grouped_turn_cache_reuses_only_the_same_message_allocation() {
        let user =
            |id: &str| serde_json::json!({"id": id, "message": {"role": "user", "content": id}});
        let mut messages = Arc::new(vec![user("first")]);
        let mut cache = None;
        let first = GroupedTurnCache::for_messages(&mut cache, &messages);
        assert!(Arc::ptr_eq(
            &first,
            &GroupedTurnCache::for_messages(&mut cache, &messages)
        ));

        Arc::make_mut(&mut messages)[0] = user("updated");
        let updated = GroupedTurnCache::for_messages(&mut cache, &messages);
        assert!(!Arc::ptr_eq(&first, &updated));
        assert_eq!(
            updated.0[0].user.as_ref().unwrap().id.as_deref(),
            Some("updated")
        );

        let source = cache.as_ref().unwrap().source.clone();
        drop(messages);
        assert!(
            source.upgrade().is_none(),
            "the cache must not pin message history"
        );
        let new_session = Arc::new(vec![user("next")]);
        let next = GroupedTurnCache::for_messages(&mut cache, &new_session);
        assert_eq!(next.0[0].user.as_ref().unwrap().id.as_deref(), Some("next"));
    }

    #[test]
    fn prepare_session_turns_caches_animation_frames_and_reuses_history_during_streaming() {
        let messages = Arc::new(vec![
            serde_json::json!({"id": "u1", "message": {"role": "user", "content": "第一轮"}}),
            serde_json::json!({"id": "a1", "message": {"role": "assistant", "content": [{"type": "text", "text": "已完成"}]}}),
            serde_json::json!({"id": "u2", "message": {"role": "user", "content": "第二轮"}}),
        ]);
        let mut snap = SessionViewSnapshot {
            id: "sess-1".into(),
            cwd: None,
            revision: 10,
            event_cursor: None,
            leaf_id: None,
            running: true,
            compacting: false,
            auto_retry: None,
            messages: Arc::clone(&messages),
            entries: Arc::new(Vec::new()),
            context_usage: None,
            usage: None,
            queue: None,
            ui: None,
            bitlocker: None,
            streaming_assistant: Some(serde_json::json!({
                "id": "a2",
                "role": "assistant",
                "content": [{"type": "text", "text": "正在"}]
            })),
            active_tools: Arc::new(BTreeMap::new()),
            active_turn_started_ms: Some(1000),
            runbook_executions: Arc::new(Vec::new()),
            runbook_exec_available: true,
            estimated_bytes: 256,
        };

        let mut grouped_cache = None;
        let mut next_gen = 0u64;
        let mut prepared_cache = None;

        // 1. Same revision (animation frame): returns the exact same PreparedSessionData allocation.
        let p1 = prepare_session_turns(
            &mut grouped_cache,
            &mut next_gen,
            &mut prepared_cache,
            &snap,
        );
        let p2 = prepare_session_turns(
            &mut grouped_cache,
            &mut next_gen,
            &mut prepared_cache,
            &snap,
        );
        assert!(Arc::ptr_eq(&p1, &p2));
        assert_eq!(p1.turns.len(), 2);

        // 2. Streaming delta (revision bumps, `messages` Arc unchanged):
        //    - `messages_generation` stays stable (tool caches stay warm)
        //    - Historical turn 0 reuses the exact same `Arc<PreparedTurn>`
        //    - Only active tail turn 1 updates its text.
        snap.revision = 11;
        snap.streaming_assistant = Some(serde_json::json!({
            "id": "a2",
            "role": "assistant",
            "content": [{"type": "text", "text": "正在采集整机概览"}]
        }));
        let p3 = prepare_session_turns(
            &mut grouped_cache,
            &mut next_gen,
            &mut prepared_cache,
            &snap,
        );
        assert!(!Arc::ptr_eq(&p1, &p3));
        assert_eq!(p1.messages_generation, p3.messages_generation);
        assert!(Arc::ptr_eq(&p1.turns[0], &p3.turns[0]));
        assert!(!Arc::ptr_eq(&p1.turns[1], &p3.turns[1]));
        assert_eq!(
            p3.turns[1].split.as_ref().unwrap().final_text,
            "正在采集整机概览"
        );
    }

    #[test]
    fn prepare_session_turns_prefers_entries_and_preserves_compaction_summary() {
        let entries = Arc::new(vec![
            serde_json::json!({"id": "u1", "message": {"role": "user", "content": "压缩前提问", "timestamp": 1000}}),
            serde_json::json!({"id": "a1", "message": {"role": "assistant", "content": [{"type": "text", "text": "压缩前回复"}], "timestamp": 1100}}),
            serde_json::json!({"id": "c1", "message": {"role": "compactionSummary", "summary": "已完成历史总结", "tokensBefore": 148000, "timestamp": 1200}}),
            serde_json::json!({"id": "u2", "message": {"role": "user", "content": "压缩后继续", "timestamp": 1300}}),
        ]);
        let snap = SessionViewSnapshot {
            id: "sess-compact".into(),
            cwd: None,
            revision: 1,
            event_cursor: None,
            leaf_id: Some("u2".into()),
            running: false,
            compacting: false,
            auto_retry: None,
            messages: Arc::new(vec![
                serde_json::json!({"role": "compactionSummary", "summary": "已完成历史总结", "tokensBefore": 148000, "timestamp": 1200}),
                serde_json::json!({"role": "user", "content": "压缩后继续", "timestamp": 1300}),
            ]),
            entries,
            context_usage: None,
            usage: None,
            queue: None,
            ui: None,
            bitlocker: None,
            streaming_assistant: None,
            active_tools: Arc::new(BTreeMap::new()),
            active_turn_started_ms: None,
            runbook_executions: Arc::new(Vec::new()),
            runbook_exec_available: true,
            estimated_bytes: 512,
        };
        let mut grouped_cache = None;
        let mut next_gen = 0u64;
        let mut prepared_cache = None;
        let prepared = prepare_session_turns(
            &mut grouped_cache,
            &mut next_gen,
            &mut prepared_cache,
            &snap,
        );
        // Should retain pre-compaction turn + standalone compaction turn + post-compaction turn.
        assert_eq!(prepared.turns.len(), 3);
        let locate = |id| find_locate_target(&snap, &prepared.turns, id).unwrap().row;
        assert_eq!(
            locate("a1"),
            MessageListRowKind::TurnFinalMarkdown { turn_idx: 0 }
        );
        assert_eq!(
            locate("c1"),
            MessageListRowKind::TurnCompaction { turn_idx: 1 }
        );
        assert_eq!(locate("u2"), MessageListRowKind::TurnUser { turn_idx: 2 });
    }

    #[test]
    fn sync_virtual_list_state_preserves_stable_rows_and_splices_prefix_or_suffix() {
        let row = |key: &str, sig: u64| MessageListRow {
            key: key.to_owned(),
            height_sig: sig,
            kind: MessageListRowKind::Compacting,
            top_gap: space::GROUP,
            bottom_pad: px(0.0),
            turn_idx: None,
            locate_bar: None,
        };
        let list_state = ListState::new(0, ListAlignment::Top, px(640.0));
        let mut last_sid = None;
        let mut last_fp = Vec::new();

        // Initial session load resets item count.
        let r1 = vec![row("u:1", 1), row("f:1", 10), row("ft:1", 0)];
        assert!(sync_virtual_list_state(
            &list_state,
            &mut last_sid,
            &mut last_fp,
            "s1",
            &r1,
        ));
        assert_eq!(list_state.item_count(), 3);

        // Scroll frame (identical keys & sigs): no reset, same count.
        assert!(!sync_virtual_list_state(
            &list_state,
            &mut last_sid,
            &mut last_fp,
            "s1",
            &r1,
        ));
        assert_eq!(list_state.item_count(), 3);

        // Append tail rows (new turn streaming): suffix splice grows item count.
        let r2 = vec![
            row("u:1", 1),
            row("f:1", 10),
            row("ft:1", 0),
            row("u:2", 2),
            row("f:2", 20),
        ];
        assert!(!sync_virtual_list_state(
            &list_state,
            &mut last_sid,
            &mut last_fp,
            "s1",
            &r2,
        ));
        assert_eq!(list_state.item_count(), 5);

        // Prepend earlier turns ("show earlier"): prefix splice preserves tail.
        let r3 = vec![
            row("u:0", 0),
            row("f:0", 5),
            row("u:1", 1),
            row("f:1", 10),
            row("ft:1", 0),
            row("u:2", 2),
            row("f:2", 21),
        ];
        assert!(!sync_virtual_list_state(
            &list_state,
            &mut last_sid,
            &mut last_fp,
            "s1",
            &r3,
        ));
        assert_eq!(list_state.item_count(), 7);

        // Session switch resets cleanly.
        let r4 = vec![row("u:9", 9)];
        assert!(sync_virtual_list_state(
            &list_state,
            &mut last_sid,
            &mut last_fp,
            "s2",
            &r4,
        ));
        assert_eq!(list_state.item_count(), 1);
    }

    #[test]
    fn prepare_session_turns_emits_live_working_segment_before_first_streaming_chunk() {
        let messages = Arc::new(vec![
            serde_json::json!({"id": "u1", "message": {"role": "user", "content": "高延迟提供商测试"}}),
        ]);
        let mut snap = SessionViewSnapshot {
            id: "sess-high-latency".into(),
            cwd: None,
            revision: 1,
            event_cursor: None,
            leaf_id: Some("u1".into()),
            running: true,
            compacting: false,
            auto_retry: None,
            messages: Arc::clone(&messages),
            entries: Arc::new(Vec::new()),
            context_usage: None,
            usage: None,
            queue: None,
            ui: None,
            bitlocker: None,
            streaming_assistant: None,
            active_tools: Arc::new(BTreeMap::new()),
            active_turn_started_ms: Some(1_000),
            runbook_executions: Arc::new(Vec::new()),
            runbook_exec_available: true,
            estimated_bytes: 128,
        };

        let mut grouped_cache = None;
        let mut next_gen = 0u64;
        let mut prepared_cache = None;

        // 1. 首 token 尚未返回（running=true 且 streaming_assistant=None）：
        //    活跃轮次必须立即具备 `split` 与 `process-start` 首段，确保「工作中 Xs」即时渲染。
        let waiting = prepare_session_turns(
            &mut grouped_cache,
            &mut next_gen,
            &mut prepared_cache,
            &snap,
        );
        assert_eq!(waiting.turns.len(), 1);
        let live_idx = active_prepared_turn_index(&waiting.turns, snap.running);
        assert_eq!(live_idx, Some(0));
        let split = waiting.turns[0]
            .split
            .as_ref()
            .expect("live turn without streaming chunk must still initialize split");
        assert_eq!(waiting.turns[0].segments.len(), 1);
        assert_eq!(waiting.turns[0].segments[0].key, "process-start");
        assert_eq!(waiting.turns[0].segments[0].kind, TurnSegmentKind::Process);
        assert!(
            MessageListView::resolve_process_segment_sub_label(
                &snap,
                split,
                &waiting.turns[0].segments[0],
                0,
                waiting.tool_results.by_call_id(),
                true,
            )
            .is_some(),
            "live process-start segment must not be hidden before first token arrives"
        );

        // 2. 运行结束且仍无任何 assistant 回复时恢复为无过程段，不残留空「工作中」行。
        snap.running = false;
        snap.revision = 2;
        snap.active_turn_started_ms = None;
        let settled = prepare_session_turns(
            &mut grouped_cache,
            &mut next_gen,
            &mut prepared_cache,
            &snap,
        );
        assert!(settled.turns[0].split.is_none());
        assert!(settled.turns[0].segments.is_empty());

        // 3. 即使尚无用户条目（仅收到 agent_start），running=true 也应提供活跃占位轮次。
        let empty_snap = SessionViewSnapshot {
            id: "sess-empty-running".into(),
            messages: Arc::new(Vec::new()),
            entries: Arc::new(Vec::new()),
            leaf_id: None,
            running: true,
            revision: 3,
            active_turn_started_ms: Some(2_000),
            ..snap
        };
        let empty_waiting = prepare_session_turns(
            &mut grouped_cache,
            &mut next_gen,
            &mut prepared_cache,
            &empty_snap,
        );
        assert_eq!(empty_waiting.turns.len(), 1);
        assert_eq!(
            active_prepared_turn_index(&empty_waiting.turns, true),
            Some(0)
        );
        assert_eq!(empty_waiting.turns[0].segments[0].key, "process-start");
    }

    #[test]
    fn live_second_delay_aligns_to_next_whole_second_boundary() {
        // At 0ms elapsed -> wakes at ~1012ms (just past 1000ms -> ticks 1s -> 2s)
        assert_eq!(next_live_second_delay_ms(Some(10_000), 10_000), 1012);
        // At 350ms elapsed -> wakes in 662ms (at 1012ms elapsed)
        assert_eq!(next_live_second_delay_ms(Some(10_000), 10_350), 662);
        // At 995ms elapsed -> clamps minimum wait safely above 0
        assert_eq!(next_live_second_delay_ms(Some(10_000), 10_995), 28);
        assert_eq!(next_live_second_delay_ms(None, 10_000), 1000);
    }

    #[test]
    fn working_wait_gate_skips_fast_ttft_and_mounts_after_300ms() {
        // 1. Sub-300ms with no content stays Pending (hidden).
        let pending = advance_working_wait_gate(None, 10_000, 10_120, false);
        assert_eq!(
            pending,
            WorkingWaitGateState::Pending { started_ms: 10_000 }
        );

        // 2. First token or process block arriving before 300ms permanently skips waiting state.
        let skipped = advance_working_wait_gate(Some(pending), 10_050, 10_250, true);
        assert_eq!(skipped, WorkingWaitGateState::Skipped);
        assert_eq!(
            advance_working_wait_gate(Some(skipped), 10_050, 12_000, true),
            WorkingWaitGateState::Skipped
        );

        // 3. Passing 300ms with no content mounts the waiting row and keeps it mounted.
        let shown = advance_working_wait_gate(Some(pending), 10_050, 10_300, false);
        assert_eq!(shown, WorkingWaitGateState::Shown);
        assert_eq!(
            advance_working_wait_gate(Some(shown), 10_050, 10_500, true),
            WorkingWaitGateState::Shown
        );
        // 4. Content arriving before 300ms skips wait row even if next render is past 300ms.
        assert_eq!(
            advance_working_wait_gate(Some(pending), 10_050, 10_400, true),
            WorkingWaitGateState::Skipped
        );
        assert_eq!(
            advance_working_wait_gate(None, 10_050, 10_400, true),
            WorkingWaitGateState::Skipped
        );
    }

    #[test]
    fn user_bubble_metrics_handle_single_multiline_and_attached_images() {
        // 1. Short single-line text in edit mode keeps 40px min content + 34px chrome = 74px,
        //    and exact 24px body + 2px optical pb + 26px chrome = 52px height.
        let tiny = compute_user_bubble_metrics(16.0, 1, true, 0, true, 816.0, 24.0, 1.0);
        assert_eq!(tiny.target_w, 74.0);
        assert_eq!(tiny.target_h, 52.0);

        // 2. Long multi-line text clamps width to 640px and grows height without scrollbar cap.
        let long = compute_user_bubble_metrics(1200.0, 3, true, 0, true, 816.0, 24.0, 1.0);
        assert_eq!(long.max_bubble_w, 640.0);
        assert_eq!(long.content_w, 606.0);
        assert_eq!(long.target_w, 640.0);
        assert_eq!(long.target_h, 3.0 * 24.0 + 2.0 + 26.0);

        // 3. Two attached images (88×68) + short text expand width to 2*88 + 8 + 34 = 218px,
        //    and height to 68 + 8 + (24 + 2) + 26 = 128px.
        let two_img_edit = compute_user_bubble_metrics(32.0, 1, true, 2, true, 816.0, 24.0, 1.0);
        assert_eq!(two_img_edit.images_w, 184.0);
        assert_eq!(two_img_edit.images_h, 68.0);
        assert_eq!(two_img_edit.target_w, 218.0);
        assert_eq!(two_img_edit.target_h, 128.0);

        // 4. Pure-image resting bubble (no text, not editing) omits text row & 8px gap:
        //    height = 68 + 26 = 94px; entering edit mode smoothly expands 94 -> 128px.
        let pure_img_view = compute_user_bubble_metrics(0.0, 0, false, 2, false, 816.0, 24.0, 1.0);
        assert_eq!(pure_img_view.target_w, 218.0);
        assert_eq!(pure_img_view.target_h, 94.0);
        let pure_img_edit = compute_user_bubble_metrics(0.0, 1, false, 2, true, 816.0, 24.0, 1.0);
        assert_eq!(pure_img_edit.target_w, 218.0);
        assert_eq!(pure_img_edit.target_h, 128.0);

        // 5. Seven images wrap across 2 rows (6 + 1 inside 606px content width):
        //    images_w = 6*88 + 5*8 = 568px, images_h = 2*68 + 8 = 144px.
        let seven_img = compute_user_bubble_metrics(32.0, 1, true, 7, true, 816.0, 24.0, 1.0);
        assert_eq!(seven_img.images_w, 568.0);
        assert_eq!(seven_img.images_h, 144.0);
        assert_eq!(seven_img.target_w, 602.0);
        assert_eq!(seven_img.target_h, 144.0 + 8.0 + 26.0 + 26.0);

        // 6. Narrow viewport clamps bubble width to available row width and wraps 4 images to 3 per row.
        let narrow = compute_user_bubble_metrics(400.0, 2, true, 4, true, 360.0, 24.0, 1.0);
        assert_eq!(narrow.max_bubble_w, 360.0);
        assert_eq!(narrow.target_w, 360.0);
        assert_eq!(narrow.images_w, 280.0);
        assert_eq!(narrow.images_h, 144.0);
    }

    #[gpui::test]
    fn inline_edit_without_changes_restores_follow_unless_scrolled_away(
        cx: &mut gpui::TestAppContext,
    ) {
        use cst_client::state::ClientSnapshot;

        cx.update(gpui_kit::init);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = ClientHandle::for_snapshot_test(rt.handle(), ClientSnapshot::default());
        let window = cx.add_window(|_, _| MessageListView::new(client));
        window
            .update(cx, |view, window, cx| {
                for prior in [true, false] {
                    for submit in [true, false] {
                        for scroll_away in [false, true] {
                            if prior {
                                view.scroll_to_bottom_and_follow(cx);
                            } else {
                                view.scroll_to_top(cx);
                            }
                            view.start_inline_edit(
                                "session".to_owned(),
                                "turn".to_owned(),
                                "u1".to_owned(),
                                "message".to_owned(),
                                Vec::new(),
                                window,
                                cx,
                            );
                            assert!(!view.is_auto_following());
                            if scroll_away {
                                view.handle_smooth_wheel_event(
                                    SmoothWheelEvent {
                                        delta_down_px: -40.0,
                                        current_top_px: 500.0,
                                        target_top_px: 460.0,
                                        max_scroll_px: 500.0,
                                        animating: true,
                                    },
                                    cx,
                                );
                            }
                            if submit {
                                view.submit_inline_edit(cx);
                            } else {
                                assert!(view.dismiss_inline_edit(window, cx));
                            }
                            assert!(view.inline_edit_textarea().is_none());
                            assert_eq!(view.is_auto_following(), prior && !scroll_away);
                        }
                    }
                }
            })
            .unwrap();
    }

    #[gpui::test]
    async fn message_list_renders_user_bubble_and_inline_edit_inside_virtual_list(
        cx: &mut gpui::TestAppContext,
    ) {
        use cst_client::state::ClientSnapshot;
        use gpui_kit::test::TestWindowExt as _;

        cx.update(gpui_kit::init);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let session_id = "sess-user-bubble-list-render".to_owned();
        let entry = serde_json::json!({
            "id": "u1",
            "message": {
                "role": "user",
                "content": "这张图片的大小是多大的"
            }
        });
        let session = Arc::new(SessionViewSnapshot {
            id: session_id.clone(),
            cwd: None,
            revision: 1,
            event_cursor: None,
            leaf_id: Some("u1".into()),
            running: false,
            compacting: false,
            auto_retry: None,
            messages: Arc::new(vec![entry.clone()]),
            entries: Arc::new(vec![entry]),
            context_usage: None,
            usage: None,
            queue: None,
            ui: None,
            bitlocker: None,
            streaming_assistant: None,
            active_tools: Arc::new(BTreeMap::new()),
            active_turn_started_ms: None,
            runbook_executions: Arc::new(Vec::new()),
            runbook_exec_available: true,
            estimated_bytes: 128,
        });
        let mut loaded_sessions = BTreeMap::new();
        loaded_sessions.insert(session_id.clone(), session);
        let mut snapshot = ClientSnapshot::default();
        snapshot.revision = 1;
        snapshot.loaded_sessions = Arc::new(loaded_sessions);
        let client = ClientHandle::for_snapshot_test(rt.handle(), snapshot);
        let sid_init = session_id.clone();

        let window = cx.add_window(|_window, cx| {
            let mut view = MessageListView::new(client);
            view.set_session_id(Some(sid_init), cx);
            view
        });

        // Frame 1: initial render of TurnUser inside `gpui::list` must never re-entrantly borrow `ListState`.
        cx.update_window(*window, |_view, window, cx| {
            window.refresh();
            window.render_frame(cx);
        })
        .unwrap();

        // Enter inline edit mode and step animation frames + multi-line text update + dismiss.
        window
            .update(cx, |view, window, cx| {
                view.start_inline_edit(
                    session_id.clone(),
                    "u1".to_owned(),
                    "u1".to_owned(),
                    "这张图片的大小是多大的".to_owned(),
                    Vec::new(),
                    window,
                    cx,
                );
            })
            .unwrap();

        for _ in 0..3 {
            cx.executor().advance_clock(Duration::from_millis(60));
            cx.update_window(*window, |_view, window, cx| {
                window.refresh();
                window.render_frame(cx);
            })
            .unwrap();
        }

        window
            .update(cx, |view, window, cx| {
                if let Some(ed) = view.inline_edit.as_ref() {
                    ed.textarea.update(cx, |ta, cx| {
                        ta.set_value("第一行内容\n第二行追加内容", window, cx);
                    });
                }
                cx.notify();
            })
            .unwrap();

        cx.executor().advance_clock(Duration::from_millis(120));
        cx.update_window(*window, |_view, window, cx| {
            window.refresh();
            window.render_frame(cx);
        })
        .unwrap();

        window
            .update(cx, |view, window, cx| {
                assert!(view.dismiss_inline_edit(window, cx));
            })
            .unwrap();

        cx.executor().advance_clock(Duration::from_millis(350));
        cx.update_window(*window, |_view, window, cx| {
            window.refresh();
            window.render_frame(cx);
        })
        .unwrap();
    }

    #[test]
    fn stream_markdown_key_stays_stable_across_stream_to_persisted_handoff() {
        let user_entry = serde_json::json!({
            "id": "u-1",
            "message": { "role": "user", "content": "测试", "timestamp": 1000 }
        });
        let make_snap = |entries: Vec<Value>, streaming: Option<Value>, running: bool, rev: u64| {
            SessionViewSnapshot {
                id: "s-stream-key".to_owned(),
                cwd: None,
                revision: rev,
                event_cursor: None,
                leaf_id: None,
                running,
                compacting: false,
                auto_retry: None,
                messages: Arc::new(Vec::new()),
                entries: Arc::new(entries),
                context_usage: None,
                usage: None,
                queue: None,
                ui: None,
                bitlocker: None,
                streaming_assistant: streaming,
                active_tools: Arc::new(BTreeMap::new()),
                active_turn_started_ms: Some(1000),
                runbook_executions: Arc::new(Vec::new()),
                runbook_exec_available: true,
                estimated_bytes: 256,
            }
        };

        let mut grouped = None;
        let mut msg_gen = 0u64;
        let mut prepared = None;

        // 1. Live streaming (`streaming_assistant` without id -> fallback `entry-1`).
        let s1 = make_snap(
            vec![user_entry.clone()],
            Some(serde_json::json!({
                "role": "assistant",
                "content": [{ "type": "text", "text": "正在输出回答内容" }],
                "timestamp": 2000
            })),
            true,
            1,
        );
        let p1 = prepare_session_turns(&mut grouped, &mut msg_gen, &mut prepared, &s1);
        let k1 = final_markdown_stream_key(
            &turn_stable_key(&p1.turns[0].turn, 0),
            p1.turns[0].turn.assistants.len(),
        );

        // 2. `message_end` inserts synthetic `stream-assistant-1` while `running` is still true.
        let s2 = make_snap(
            vec![
                user_entry.clone(),
                serde_json::json!({
                    "id": "stream-assistant-1",
                    "message": {
                        "role": "assistant",
                        "content": [{ "type": "text", "text": "正在输出回答内容。" }],
                        "timestamp": 2000
                    }
                }),
            ],
            None,
            true,
            2,
        );
        let p2 = prepare_session_turns(&mut grouped, &mut msg_gen, &mut prepared, &s2);
        let k2 = final_markdown_stream_key(
            &turn_stable_key(&p2.turns[0].turn, 0),
            p2.turns[0].turn.assistants.len(),
        );

        // 3. `entry_appended` upgrades to real persisted UUID and `agent_settled` ends the turn.
        let s3 = make_snap(
            vec![
                user_entry,
                serde_json::json!({
                    "id": "entry-uuid-99",
                    "message": {
                        "role": "assistant",
                        "content": [{ "type": "text", "text": "正在输出回答内容。" }],
                        "timestamp": 2000
                    }
                }),
            ],
            None,
            false,
            3,
        );
        let p3 = prepare_session_turns(&mut grouped, &mut msg_gen, &mut prepared, &s3);
        let k3 = final_markdown_stream_key(
            &turn_stable_key(&p3.turns[0].turn, 0),
            p3.turns[0].turn.assistants.len(),
        );

        assert_eq!(k1, k2, "stream key must not change on message_end");
        assert_eq!(k2, k3, "stream key must not change on entry_appended");
    }
}
