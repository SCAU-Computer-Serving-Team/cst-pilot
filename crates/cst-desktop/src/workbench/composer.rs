use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cst_client::{
    ClientError, ClientHandle, ComposerDraft, DraftKey, InlineToken as DraftToken,
    KeyboardFocusStyleDto, VoicePackageStateDto, VoicePolishRequestDto, VoiceSettingsDto,
    VoiceTriggerModeDto,
    voice_fsm::{
        self, PendingPolishSpan, VOICE_POLISH_HARD_TIMEOUT_MS, VoiceFsmEffect, VoiceFsmEvent,
        VoiceFsmState, VoiceOpId, VoicePolishReason, should_bypass_polish, utf8_to_utf16_offset,
        utf16_to_utf8_offset,
    },
};
use gpui::{
    ClipboardEntry, ClipboardItem, EntityInputHandler, ExternalPaths, HighlightStyle, ImageSource,
    KeyDownEvent, MouseMoveEvent, ObjectFit, PathPromptOptions, Pixels, Point, StyledImage as _,
    Transformation, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::motion::{MotionStatus, Transition, TransitionState, transition_with_status};
use gpui_kit::component::input::{
    Enter, IndentInline, InlineToken as UiInlineToken, InputContent, InputEvent, MoveDown, MoveUp,
    OutdentInline, TextDecoration, Textarea, TextareaState,
};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, TestSupportExt, Window, div, img, px,
};
use serde_json::Value;

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_surface};
use crate::theme::kbd_focus::{
    DialogNavStep, KbdDynamicBoundsTracker, KbdDynamicSpec, KbdMenuStep, KbdRailPlacement, KbdTone,
    pointer_moved_past_threshold, render_gliding_dynamic_indicator, resolve_dialog_nav_key,
    resolve_menu_nav_key,
};
use crate::theme::motion::{DesktopTooltipExt as _, IconPressExt as _};
use crate::theme::smooth_scroll::{
    EditorSmoothScrollHandle, SmoothWheelController, smooth_wheel_scroll,
};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, icon, motion,
    radius, scale, space,
};
use crate::voice::audio::{CaptureEndReason, VoiceCaptureHandle};
use crate::voice::hotkey::{
    format_voice_hotkey_label, is_standalone_modifier_hotkey, modifier_down,
};
use crate::workbench::image_viewer::{
    LightboxImageTarget, gpui_image_from_handle, render_env_corner_badge,
};
use crate::workbench::model_picker::{
    ModelPickerPage, render_context_quota_popover, render_context_ring_button,
    render_model_picker_popover, resolve_scoped_models, thinking_level_label,
};
use crate::workbench::queue_bar::{
    ParsedQueueSnapshot, QueueBarCallbacks, QueueBarKbdProps, QueueBarMotionProps, QueueMutation,
    QueueRowAction, VisibleQueueItem, expected_queue_slot_height, queue_item_action_slots,
    render_queue_bar,
};

#[derive(Debug, Clone)]
pub enum ComposerHostEvent {
    SubmittedToSession {
        session_id: String,
    },
    RequestEditQueueItem {
        session_id: String,
        item: VisibleQueueItem,
        version: u64,
    },
    MissingCredentials {
        provider: String,
    },
    NavigateSlashRoute(SlashNavigationTarget),
    OpenAccountPage,
    OpenSessionInsights(Option<String>),
    OpenLightbox(LightboxImageTarget),
    VoicePackNotInstalled,
    ErrorMessage(String),
    TopNotice(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashNavigationTarget {
    Tree,
    Export,
    ForkLatest,
    OpenPwshShell,
}

#[derive(Debug, Clone)]
pub struct SlashEntrySpec {
    pub command: &'static str,
    pub short_label: &'static str,
    pub description: &'static str,
    pub is_skill_or_token: bool,
    pub nav_target: Option<SlashNavigationTarget>,
}

pub const SLASH_CATALOG: &[SlashEntrySpec] = &[
    SlashEntrySpec {
        command: "/skill:disk",
        short_label: "disk",
        description: "分区容量、磁盘健康与目录空间排查",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:ls",
        short_label: "ls",
        description: "浏览指定目录结构与文件属性",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:sys",
        short_label: "sys",
        description: "整机硬件、处理器、内存、显卡与传感器采样",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:startup",
        short_label: "startup",
        description: "开机自启项、计划任务与第三方服务审查",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:eventlog",
        short_label: "eventlog",
        description: "系统与应用程序关键事件日志检索",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:driver",
        short_label: "driver",
        description: "异常设备、驱动版本与硬件连接排查",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:files",
        short_label: "files",
        description: "查找文件和检索正文",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:web-search",
        short_label: "web-search",
        description: "联网检索错误码与技术资料",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:runbook",
        short_label: "runbook",
        description: "生成可审阅的内置 Pwsh 7 修复命令清单",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:bitlocker",
        short_label: "bitlocker",
        description: "BitLocker 卷状态核查、解锁与关闭加密",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:codemode",
        short_label: "codemode",
        description: "在只读脚本沙箱内并发排查与汇总结果",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/skill:pwsh",
        short_label: "pwsh",
        description: "只读内置 Pwsh 7 诊断与网络排障",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/shell",
        short_label: "shell",
        description: "打开内置 Pwsh 7 终端",
        is_skill_or_token: false,
        nav_target: Some(SlashNavigationTarget::OpenPwshShell),
    },
    SlashEntrySpec {
        command: "/compact",
        short_label: "compact",
        description: "压缩当前会话上下文历史",
        is_skill_or_token: true,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/context",
        short_label: "context",
        description: "查看当前会话的上下文容量与明细",
        is_skill_or_token: false,
        nav_target: None,
    },
    SlashEntrySpec {
        command: "/tree",
        short_label: "tree",
        description: "打开会话分支树视图",
        is_skill_or_token: false,
        nav_target: Some(SlashNavigationTarget::Tree),
    },
    SlashEntrySpec {
        command: "/export",
        short_label: "export",
        description: "预览并导出当前会话",
        is_skill_or_token: false,
        nav_target: Some(SlashNavigationTarget::Export),
    },
    SlashEntrySpec {
        command: "/fork",
        short_label: "fork",
        description: "从当前对话节点派生新会话",
        is_skill_or_token: false,
        nav_target: Some(SlashNavigationTarget::ForkLatest),
    },
];

fn shell_submission(draft: &ComposerDraft) -> Option<bool> {
    let mut words = draft.text.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("/shell") {
        return None;
    }
    Some(words.next().is_none() && draft.images.is_empty() && draft.tokens.is_empty())
}

fn context_submission(draft: &ComposerDraft) -> Option<bool> {
    let mut words = draft.text.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("/context") {
        return None;
    }
    Some(words.next().is_none() && draft.images.is_empty() && draft.tokens.is_empty())
}

fn icon_for_token_key(key: &str) -> IconName {
    if key.starts_with("file:") {
        return IconName::FileText;
    }
    let normalized = key
        .strip_prefix("/skill:")
        .or_else(|| key.strip_prefix('/'))
        .unwrap_or(key);
    match normalized {
        "disk" => IconName::HardDrive,
        "ls" => IconName::FolderOpen,
        "sys" => IconName::Activity,
        "startup" => IconName::Play,
        "eventlog" => IconName::FileClock,
        "driver" => IconName::Settings2,
        "pwsh" => IconName::FileTerminal,
        "runbook" => IconName::FileText,
        "shell" => IconName::SquareTerminal,
        "context" => IconName::Activity,
        "bitlocker" => IconName::Shield,
        "tree" => IconName::GitBranch,
        "export" => IconName::FileDown,
        "fork" => IconName::GitFork,
        _ => IconName::Layers,
    }
}

#[derive(Debug, Clone)]
enum CompletionPopupState {
    Slash {
        replace_range: Range<usize>,
        items: Vec<SlashEntrySpec>,
        selected_idx: usize,
    },
    Files {
        replace_range: Range<usize>,
        query: String,
        paths: Vec<String>,
        selected_idx: usize,
    },
}

/// Splits a workspace relative path into `(primary_name, parent_dir)` for completion display.
fn split_workspace_path_display(path: &str) -> (&str, Option<&str>) {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return (path, None);
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => {
            let name = &path[idx + 1..];
            let parent = &trimmed[..idx];
            if parent.is_empty() {
                (name, None)
            } else {
                (name, Some(parent))
            }
        }
        None => (path, None),
    }
}

fn render_completion_header(
    title: impl Into<SharedString>,
    hint: &'static str,
    palette: &DesktopPalette,
) -> gpui_kit::Div {
    div()
        .relative()
        .w_full()
        .h(height::COMPACT)
        .px(space::INLINE)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(space::INLINE)
        .child(
            apply_scale(div(), scale::CAPTION_MEDIUM)
                .min_w_0()
                .truncate()
                .text_color(palette.text_secondary)
                .child(cjk_inline_label(title)),
        )
        .child(
            apply_scale(div(), scale::CAPTION)
                .flex_shrink_0()
                .text_color(palette.text_muted)
                .child(cjk_inline_label(hint)),
        )
}

fn icon_for_workspace_path(path: &str) -> IconName {
    if path.ends_with('/') || path.ends_with('\\') {
        return IconName::Folder;
    }
    let ext = path
        .rsplit('.')
        .next()
        .filter(|e| *e != path)
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" | "avif") => {
            IconName::Image
        }
        Some(
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt" | "c"
            | "h" | "cpp" | "hpp" | "cs" | "ps1" | "psm1" | "sh" | "bash" | "bat" | "cmd" | "json"
            | "jsonc" | "toml" | "yaml" | "yml" | "xml" | "html" | "css" | "scss" | "sql" | "glsl"
            | "hlsl" | "wgsl" | "lua" | "rb" | "php" | "swift",
        ) => IconName::FileCode,
        _ => IconName::FileText,
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct ComposerInputHeightCache {
    last_width: f32,
    measured_h: f32,
    snap_next: bool,
}

#[derive(Debug, Default, Clone)]
struct QueueContainerMotionCache {
    session_id: String,
    initialized: bool,
    snap_next: bool,
    measured_count: usize,
    measured_h: f32,
    seen_ids: BTreeSet<String>,
    last_non_empty: Option<ParsedQueueSnapshot>,
}

const VOICE_WAVE_BAR_COUNT: usize = 24;
const VOICE_REDUCE_MOTION_BARS: [f32; VOICE_WAVE_BAR_COUNT] = [
    0.05, 0.05, 0.08, 0.25, 0.55, 0.82, 0.45, 0.20, 0.52, 0.90, 0.55, 0.22, 0.08, 0.05, 0.05, 0.20,
    0.58, 0.88, 0.52, 0.25, 0.65, 0.80, 0.42, 0.22,
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct LiveVoiceSpan {
    // Only the preview receives partial revisions. The editor keeps its IME, undo history
    // and workspace draft unchanged until we have a final transcript.
    preview: Entity<TextareaState>,
    start_byte: usize,
    inserted: String,
}

fn composer_motion_allowed(window: &Window, cx: &App) -> bool {
    let viewport = window.viewport_size();
    window.is_window_active()
        && window.is_visible()
        && !cx.reduce_motion()
        && viewport.width > px(1.0)
        && viewport.height > px(1.0)
}

struct VoiceRecordingState {
    op_id: VoiceOpId,
    draft_key: DraftKey,
    started_at: Instant,
    handle: Option<VoiceCaptureHandle>,
    bars: [f32; VOICE_WAVE_BAR_COUNT],
    elapsed_secs: u64,
    started_by_hotkey_hold: bool,
    stream_stop: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy)]
struct VoiceSettleFade {
    start_byte: usize,
    end_byte: usize,
    started_at: Instant,
}

#[derive(Debug, Clone)]
struct PendingVoiceLocalCommit {
    op_id: VoiceOpId,
    raw_text: String,
    segments: Vec<String>,
    speculative_polished: Option<String>,
    is_cutoff: bool,
}

pub struct ComposerView {
    client: ClientHandle,
    draft_key: DraftKey,
    last_synced_edit_rev: u64,
    had_active_ime_mark: bool,
    textarea: Entity<TextareaState>,
    textarea_scroll_handle: EditorSmoothScrollHandle,
    textarea_smooth_scroll: SmoothWheelController,
    input_height_cache: Entity<ComposerInputHeightCache>,
    queue_motion_cache: Entity<QueueContainerMotionCache>,
    completion: Option<CompletionPopupState>,
    last_completion: Option<CompletionPopupState>,
    completion_source: Option<(InputContent, usize)>,
    completion_scroll: ScrollHandle,
    completion_smooth_scroll: SmoothWheelController,
    file_search_task: Option<Task<()>>,
    submitting: Option<DraftKey>,
    model_change_pending: bool,
    thinking_sync_seq: u64,
    latest_thinking_sync: BTreeMap<String, u64>,
    picker_open: bool,
    picker_open_epoch: u64,
    picker_presence: TransitionState<f32>,
    picker_page: ModelPickerPage,
    picker_hi_idx: usize,
    picker_kbd_active: bool,
    picker_last_pointer: Option<Point<Pixels>>,
    picker_tracker: KbdDynamicBoundsTracker,
    picker_scroll: ScrollHandle,
    picker_smooth_scroll: SmoothWheelController,
    thinking_scroll: ScrollHandle,
    thinking_smooth_scroll: SmoothWheelController,
    picker_prior_focus: Option<FocusHandle>,
    comp_kbd_active: bool,
    comp_last_pointer: Option<Point<Pixels>>,
    comp_tracker: KbdDynamicBoundsTracker,
    context_popover_open: bool,
    context_popover_open_epoch: u64,
    context_presence: TransitionState<f32>,
    context_prior_focus: Option<FocusHandle>,
    queue_pending: Option<(String, ParsedQueueSnapshot)>,
    queue_receipt: Option<(String, ParsedQueueSnapshot)>,
    pending_queue_reorder: Option<(String, Vec<String>)>,
    queue_focus: FocusHandle,
    queue_kbd_active: bool,
    queue_last_pointer: Option<Point<Pixels>>,
    queue_tracker: KbdDynamicBoundsTracker,
    queue_selected_id: Option<String>,
    queue_action: Option<QueueRowAction>,
    attach_btn_focus: FocusHandle,
    capture_btn_focus: FocusHandle,
    voice_btn_focus: FocusHandle,
    model_btn_focus: FocusHandle,
    context_btn_focus: FocusHandle,
    context_insights_btn_focus: FocusHandle,
    send_btn_focus: FocusHandle,
    footer_kbd_active: bool,
    footer_last_pointer: Option<Point<Pixels>>,
    footer_tracker: KbdDynamicBoundsTracker,
    voice_settings: VoiceSettingsDto,
    voice_config_error: Option<String>,
    voice_fsm: VoiceFsmState,
    voice_recording: Option<Box<VoiceRecordingState>>,
    voice_editor_snapshot: Option<(String, usize, usize)>,
    voice_pending_segments: Vec<String>,
    voice_polish_started_at: Option<Instant>,
    voice_polish_task: Option<Task<()>>,
    voice_polish_timeout_task: Option<Task<()>>,
    voice_settle_fade: Option<VoiceSettleFade>,
    voice_applying_edit: bool,
    voice_rail_presence: TransitionState<f32>,
    voice_mic_loader_presence: TransitionState<f32>,
    voice_rail_last_secs: u64,
    voice_rail_last_bars: [f32; VOICE_WAVE_BAR_COUNT],
    composer_card_width: Rc<Cell<f32>>,
    voice_op_seq: u64,
    voice_start_task: Option<Task<()>>,
    voice_poll_task: Option<Task<()>>,
    voice_stream_task: Option<Task<Result<Option<cst_client::VoiceStream>, ClientError>>>,
    voice_live_span: Option<LiveVoiceSpan>,
    pending_voice_commit: Option<PendingVoiceLocalCommit>,
    voice_stop_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposerHostEvent> for ComposerView {}

impl Focusable for ComposerView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.textarea.read(cx).presentation().focus_handle().clone()
    }
}

fn find_model_choice<'a>(
    models: &'a cst_client::ModelsSnapshot,
    provider: &str,
    id: &str,
) -> Option<&'a cst_client::ModelChoiceDto> {
    models
        .selected
        .iter()
        .chain(models.models.iter())
        .chain(models.catalog.iter())
        .chain(models.default_model.iter())
        .find(|m| m.provider == provider && m.id == id)
}

fn active_thinking_levels<'a>(
    models: &'a cst_client::ModelsSnapshot,
    provider: &str,
    id: &str,
) -> &'a [String] {
    find_model_choice(models, provider, id)
        .map(|m| m.thinking_levels.as_slice())
        .unwrap_or_default()
}

impl ComposerView {
    pub fn new(
        client: ClientHandle,
        draft_key: DraftKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = Self::placeholder_for(&draft_key);
        let textarea_scroll_handle = EditorSmoothScrollHandle::new();
        let textarea_renderer = textarea_scroll_handle.capture_renderer();
        let textarea = cx.new(|cx| {
            let mut st = TextareaState::new(window, cx)
                .placeholder(placeholder)
                .submit_on_enter(true)
                .auto_grow(1, 8);
            st.set_scrollbar_renderer(Some(textarea_renderer));
            st
        });

        let attach_btn_focus = cx.focus_handle().tab_stop(true);
        let capture_btn_focus = cx.focus_handle().tab_stop(true);
        let voice_btn_focus = cx.focus_handle().tab_stop(true);
        let model_btn_focus = cx.focus_handle().tab_stop(true);
        let context_btn_focus = cx.focus_handle().tab_stop(true);
        let context_insights_btn_focus = cx.focus_handle().tab_stop(true);
        let send_btn_focus = cx.focus_handle().tab_stop(true);
        let queue_focus = cx.focus_handle().tab_stop(true);

        let sub = cx.subscribe_in(&textarea, window, Self::on_textarea_event);
        let obs = cx.observe_in(&textarea, window, |this, textarea, window, cx| {
            let marked = textarea
                .update(cx, |st, cx| {
                    EntityInputHandler::marked_text_range(st, window, cx)
                })
                .is_some();
            if !this.voice_applying_edit {
                let st = textarea.read(cx);
                if this.voice_live_span.as_ref().is_some_and(|span| {
                    marked || !st.selected_range().is_empty() || st.cursor() != span.start_byte
                }) {
                    this.clear_voice_preview(cx);
                }
                if this.is_voice_polishing() {
                    this.reconcile_polishing_editor_change(window, cx);
                }
            }
            if !marked {
                this.finish_ime_mark_if_ended(window, cx);
            }
            if marked {
                this.had_active_ime_mark = true;
                if this.clear_completion() {
                    cx.notify();
                }
            }
        });

        let input_height_cache = cx.new(|_| ComposerInputHeightCache {
            snap_next: true,
            ..Default::default()
        });
        let queue_motion_cache = cx.new(|_| QueueContainerMotionCache {
            snap_next: true,
            ..Default::default()
        });

        let mut view = Self {
            client,
            draft_key,
            last_synced_edit_rev: 0,
            had_active_ime_mark: false,
            textarea,
            textarea_scroll_handle,
            textarea_smooth_scroll: SmoothWheelController::new(),
            input_height_cache,
            queue_motion_cache,
            completion: None,
            last_completion: None,
            completion_source: None,
            completion_scroll: ScrollHandle::new(),
            completion_smooth_scroll: SmoothWheelController::new(),
            file_search_task: None,
            submitting: None,
            model_change_pending: false,
            thinking_sync_seq: 0,
            latest_thinking_sync: BTreeMap::new(),
            picker_open: false,
            picker_open_epoch: 0,
            picker_presence: TransitionState::default(),
            picker_page: ModelPickerPage::Main,
            picker_hi_idx: 0,
            picker_kbd_active: false,
            picker_last_pointer: None,
            picker_tracker: KbdDynamicBoundsTracker::new(),
            picker_scroll: ScrollHandle::new(),
            picker_smooth_scroll: SmoothWheelController::new(),
            thinking_scroll: ScrollHandle::new(),
            thinking_smooth_scroll: SmoothWheelController::new(),
            picker_prior_focus: None,
            comp_kbd_active: false,
            comp_last_pointer: None,
            comp_tracker: KbdDynamicBoundsTracker::new(),
            context_popover_open: false,
            context_popover_open_epoch: 0,
            context_presence: TransitionState::default(),
            context_prior_focus: None,
            queue_pending: None,
            queue_receipt: None,
            pending_queue_reorder: None,
            queue_focus,
            queue_kbd_active: false,
            queue_last_pointer: None,
            queue_tracker: KbdDynamicBoundsTracker::new(),
            queue_selected_id: None,
            queue_action: None,
            attach_btn_focus,
            capture_btn_focus,
            voice_btn_focus,
            model_btn_focus,
            context_btn_focus,
            context_insights_btn_focus,
            send_btn_focus,
            footer_kbd_active: false,
            footer_last_pointer: None,
            footer_tracker: KbdDynamicBoundsTracker::new(),
            voice_settings: VoiceSettingsDto::default(),
            voice_config_error: None,
            voice_fsm: VoiceFsmState::Idle,
            voice_recording: None,
            voice_editor_snapshot: None,
            voice_pending_segments: Vec::new(),
            voice_polish_started_at: None,
            voice_polish_task: None,
            voice_polish_timeout_task: None,
            voice_settle_fade: None,
            voice_applying_edit: false,
            voice_rail_presence: TransitionState::default(),
            voice_mic_loader_presence: TransitionState::default(),
            voice_rail_last_secs: 0,
            voice_rail_last_bars: [0.0; VOICE_WAVE_BAR_COUNT],
            composer_card_width: Rc::new(Cell::new(0.0)),
            voice_op_seq: 0,
            voice_start_task: None,
            voice_poll_task: None,
            voice_stream_task: None,
            voice_live_span: None,
            pending_voice_commit: None,
            voice_stop_task: None,
            _subscriptions: vec![sub, obs],
        };
        view.pull_from_workspace(window, cx);
        view
    }

    fn placeholder_for(key: &DraftKey) -> &'static str {
        match key {
            DraftKey::NewSession => "描述这台电脑遇到的问题…",
            DraftKey::Session(_) => "继续提问，或补充这台电脑的情况…",
        }
    }

    pub fn textarea_state(&self) -> &Entity<TextareaState> {
        &self.textarea
    }

    pub fn draft_key(&self) -> &DraftKey {
        &self.draft_key
    }

    pub fn has_unsent_draft_content(&self, cx: &App) -> bool {
        let content = self.textarea.read(cx).content();
        if !content.text().trim().is_empty() || !content.tokens().is_empty() {
            return true;
        }
        self.client
            .with_workspace(|ws| ws.draft(&self.draft_key).is_some_and(|d| !d.is_empty()))
    }

    /// Handles switching away from this composer to another draft (`next_key`), ensuring active
    /// `Polishing` transitions through `DraftSwitched` before tearing down voice tasks.
    pub fn handle_external_draft_switch(
        &mut self,
        next_key: &DraftKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.draft_key == *next_key {
            return;
        }
        if self.is_voice_polishing() {
            let next_str = Self::draft_key_label(next_key);
            self.dispatch_voice_fsm(
                VoiceFsmEvent::DraftSwitched {
                    next_draft_key: next_str,
                },
                window,
                cx,
            );
        }
        self.revert_live_voice_span(cx);
        let _ = self.cancel_voice_all_inner(cx);
        cx.notify();
    }

    /// Switches this composer between `DraftKey::NewSession` and `DraftKey::Session(id)` without losing drafts.
    pub fn set_draft_key(
        &mut self,
        next_key: DraftKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.draft_key == next_key {
            self.reconcile_external_draft_changes(window, cx);
            return;
        }
        // Change events already persist committed text; never save IME preedit on switch.
        if self.is_voice_polishing() {
            let next_str = Self::draft_key_label(&next_key);
            self.dispatch_voice_fsm(
                VoiceFsmEvent::DraftSwitched {
                    next_draft_key: next_str,
                },
                window,
                cx,
            );
        }
        self.revert_live_voice_span(cx);
        self.cancel_voice_all_inner(cx);
        self.draft_key = next_key.clone();
        self.last_synced_edit_rev = 0;
        self.clear_completion();
        self.close_picker();
        self.context_popover_open = false;
        self.context_prior_focus = None;
        self.had_active_ime_mark = false;
        self.input_height_cache.update(cx, |s, _| {
            s.measured_h = 0.0;
            s.snap_next = true;
        });
        self.queue_motion_cache.update(cx, |s, _| {
            s.session_id.clear();
            s.initialized = false;
            s.snap_next = true;
            s.measured_count = 0;
            s.measured_h = 0.0;
            s.seen_ids.clear();
            s.last_non_empty = None;
        });
        let ph = Self::placeholder_for(&next_key);
        self.textarea.update(cx, |st, cx| {
            st.set_placeholder(ph, window, cx);
        });
        self.pull_from_workspace(window, cx);
        cx.notify();
    }

    /// Returns `true` when the underlying `TextareaState` currently holds active IME preedit (`marked_text_range`).
    pub fn is_ime_composing(&self, window: &mut Window, cx: &mut App) -> bool {
        self.textarea
            .update(cx, |st, cx| {
                EntityInputHandler::marked_text_range(st, window, cx)
            })
            .is_some()
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_floating_popovers(cx);
        self.textarea.update(cx, |st, cx| {
            st.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close_floating_popovers(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if self.clear_completion() {
            changed = true;
        }
        if self.picker_open {
            self.close_picker();
            changed = true;
        }
        if self.context_popover_open {
            self.context_popover_open = false;
            self.context_prior_focus = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }

    fn is_narrow_recording(&self, window: &Window) -> bool {
        if !self.is_voice_recording() {
            return false;
        }
        let measured = self.composer_card_width.get();
        let eff_composer_w = if measured > 0.0 {
            measured
        } else {
            f32::from(window.viewport_size().width)
        };
        eff_composer_w < 520.0
    }

    pub fn open_model_picker_shortcut(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_ime_composing(window, cx) || self.is_narrow_recording(window) {
            return false;
        }
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("model_picker");
        self.clear_completion();
        self.context_popover_open = false;
        self.context_prior_focus = None;
        if self.picker_open {
            if let Some(prev) = self.close_picker() {
                prev.focus(window, cx);
            } else {
                self.focus_handle(cx).focus(window, cx);
            }
        } else {
            self.picker_open = true;
            self.picker_open_epoch = self.picker_open_epoch.wrapping_add(1);
            self.set_picker_page(ModelPickerPage::Main);
            self.picker_kbd_active = true;
            self.picker_last_pointer = Some(window.mouse_position());
            self.picker_prior_focus = window.focused(cx);
            self.model_btn_focus.focus(window, cx);
        }
        cx.notify();
        true
    }

    pub fn blur_if_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.focus_handle(cx).is_focused(window) || self.is_ime_composing(window, cx) {
            return false;
        }
        window.blur(cx);
        cx.notify();
        true
    }

    pub fn has_open_popover_or_completion(&self) -> bool {
        self.completion.is_some() || self.picker_open || self.context_popover_open
    }

    /// Closes the single topmost open composer popover (`completion` / `picker` / `context`) and
    /// restores focus; only cancels active voice recording if no overlay/popover sits above it.
    pub fn dismiss_topmost_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.clear_completion() {
            cx.notify();
            return true;
        }
        if self.picker_open {
            if self.picker_page != ModelPickerPage::Main {
                let back_idx = usize::from(self.picker_page == ModelPickerPage::Thinking);
                self.set_picker_page(ModelPickerPage::Main);
                self.picker_hi_idx = back_idx;
                cx.notify();
                return true;
            }
            if let Some(prev) = self.close_picker() {
                prev.focus(window, cx);
            } else {
                self.model_btn_focus.focus(window, cx);
            }
            cx.notify();
            return true;
        }
        if self.context_popover_open {
            self.context_popover_open = false;
            if let Some(prev) = self.context_prior_focus.take() {
                prev.focus(window, cx);
            } else {
                self.context_btn_focus.focus(window, cx);
            }
            cx.notify();
            return true;
        }
        if self.is_voice_recording() {
            return self.stop_voice_cutoff(window, cx);
        }
        false
    }

    /// Re-pulls `WorkspaceState` draft into `TextareaState` if an external action (e.g. outbox recovery / edit backfill) mutated it.
    pub fn reconcile_external_draft_changes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ext_rev = self
            .client
            .with_workspace(|ws| ws.draft_edit_revision(&self.draft_key));
        if ext_rev != self.last_synced_edit_rev && !self.is_ime_composing(window, cx) {
            self.pull_from_workspace(window, cx);
        }
    }

    pub fn persist_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_ime_composing(window, cx) {
            window.cancel_ime_composition();
        }
        let textarea = self.textarea.read(cx);
        let cursor = projected_draft_offset(&textarea.content(), textarea.cursor());
        let key = self.draft_key.clone();
        if let Some(rev) = self.client.with_workspace_mut(|ws| {
            if ws.active_draft_key() != key
                || ws.draft_edit_revision(&key) != self.last_synced_edit_rev
                || ws
                    .draft(&key)
                    .is_none_or(|d| d.cursor_char_offset == cursor)
            {
                return None;
            }
            ws.draft_mut(key.clone()).cursor_char_offset = cursor;
            Some(ws.draft_edit_revision(&key))
        }) {
            self.last_synced_edit_rev = rev;
        }
    }

    fn pull_from_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (draft, rev) = self.client.with_workspace(|ws| {
            (
                ws.draft(&self.draft_key).cloned().unwrap_or_default(),
                ws.draft_edit_revision(&self.draft_key),
            )
        });
        self.last_synced_edit_rev = rev;
        let content = build_input_content_from_draft(&draft);
        let full = content.text();
        let prefix = full.len().saturating_sub(draft.text.len());
        let body_byte = draft
            .text
            .char_indices()
            .nth(draft.cursor_char_offset)
            .map_or(draft.text.len(), |(byte, _)| byte);
        let before = &full.as_ref()[..prefix + body_byte];
        let target = gpui_kit::base::input::Position::new(
            before.bytes().filter(|byte| *byte == b'\n').count() as u32,
            before.rsplit('\n').next().unwrap_or("").chars().count() as u32,
        );
        let had_ime_mark = self.is_ime_composing(window, cx);
        if self.textarea.read(cx).content() != content || had_ime_mark {
            self.cancel_voice_all_inner(cx);
            self.clear_completion();
            self.had_active_ime_mark = false;
            if had_ime_mark {
                window.cancel_ime_composition();
            }
            self.textarea.update(cx, |st, cx| {
                EntityInputHandler::unmark_text(st, window, cx);
                st.set_value(content, window, cx);
            });
        }
        if self.textarea.read(cx).cursor_position() != target {
            let prior = window.focused(cx);
            self.textarea
                .update(cx, |st, cx| st.set_cursor_position(target, window, cx));
            if let Some(prior) = prior {
                prior.focus(window, cx);
            } else {
                window.blur(cx);
            }
        }
    }

    fn push_to_workspace(&mut self, cx: &mut Context<Self>) {
        let content = self.textarea.read(cx).content();
        let (plain_text, draft_tokens) = extract_draft_text_and_tokens(&content);
        let cursor_chars = projected_draft_offset(&content, self.textarea.read(cx).cursor());
        let key = self.draft_key.clone();
        let new_rev = self.client.with_workspace_mut(|ws| {
            let d = ws.draft_mut(key.clone());
            d.text = plain_text;
            d.tokens = draft_tokens;
            d.cursor_char_offset = cursor_chars;
            ws.draft_edit_revision(&key)
        });
        self.last_synced_edit_rev = new_rev;
    }

    fn on_textarea_event(
        &mut self,
        _textarea: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                if self.voice_applying_edit {
                    return;
                }
                self.clear_voice_preview(cx);
                if self.is_voice_polishing() {
                    self.reconcile_polishing_editor_change(window, cx);
                } else if self.voice_settle_fade.is_some() {
                    self.clear_voice_textarea_decoration(cx);
                }
                if self.is_ime_composing(window, cx) {
                    self.had_active_ime_mark = true;
                    return;
                }
                self.finish_ime_mark_if_ended(window, cx);
                self.push_to_workspace(cx);
                self.update_completion_from_caret(cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {}
            InputEvent::Blur => {
                self.clear_completion();
                self.had_active_ime_mark = false;
                cx.notify();
            }
            InputEvent::Focus => {
                if self.picker_open {
                    self.close_picker();
                }
                if self.context_popover_open {
                    self.context_popover_open = false;
                    self.context_prior_focus = None;
                }
                cx.notify();
            }
        }
    }

    fn clear_completion(&mut self) -> bool {
        self.completion_source = None;
        self.comp_kbd_active = false;
        self.comp_last_pointer = None;
        let searching = self.file_search_task.take().is_some();
        self.completion.take().is_some() || searching
    }

    fn completion_is_current(&self, cx: &App) -> bool {
        let st = self.textarea.read(cx);
        self.completion_source
            .as_ref()
            .is_some_and(|(content, caret)| *caret == st.cursor() && *content == st.content())
    }

    fn move_completion(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        if self.is_ime_composing(window, cx) {
            cx.stop_propagation();
            return;
        }
        if !self.completion_is_current(cx) {
            if self.clear_completion() {
                cx.notify();
            }
            if crate::shell::input_nav::handle_textarea_vertical_boundary(
                &self.textarea,
                forward,
                window,
                cx,
            ) {
                cx.stop_propagation();
            } else {
                cx.propagate();
            }
            return;
        }
        let Some(comp) = &mut self.completion else {
            if crate::shell::input_nav::handle_textarea_vertical_boundary(
                &self.textarea,
                forward,
                window,
                cx,
            ) {
                cx.stop_propagation();
            } else {
                cx.propagate();
            }
            return;
        };
        let (index, len, separator) = match comp {
            CompletionPopupState::Slash {
                items,
                selected_idx,
                ..
            } => {
                let separator = items
                    .iter()
                    .position(|item| !item.command.starts_with("/skill:"))
                    .filter(|i| *i > 0);
                (selected_idx, items.len(), separator)
            }
            CompletionPopupState::Files {
                paths,
                selected_idx,
                ..
            } => (selected_idx, paths.len(), None),
        };
        if len == 0 {
            cx.propagate();
            return;
        }
        *index = if forward {
            (*index + 1) % len
        } else {
            (*index + len - 1) % len
        };
        let scroll_row = *index + usize::from(separator.is_some_and(|i| *index >= i));
        self.comp_kbd_active = true;
        self.comp_last_pointer = Some(window.mouse_position());
        self.completion_scroll.scroll_to_item(scroll_row);
        cx.stop_propagation();
        cx.notify();
    }

    fn complete_on_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        if self.is_ime_composing(window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.completion.is_some() && self.completion_is_current(cx) {
            cx.stop_propagation();
            self.accept_selected_completion(window, cx);
            return;
        }
        // No active completion menu: let Tab move focus out of the composer into footer controls.
        cx.propagate();
    }

    fn close_picker(&mut self) -> Option<FocusHandle> {
        self.picker_open = false;
        self.picker_kbd_active = false;
        self.picker_last_pointer = None;
        self.picker_prior_focus.take()
    }

    fn set_picker_page(&mut self, page: ModelPickerPage) {
        self.picker_page = page;
        self.picker_hi_idx = 0;
        self.picker_scroll = ScrollHandle::new();
    }

    fn handle_picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.picker_open || !self.model_btn_focus.is_focused(window) {
            return;
        }
        if event.keystroke.key.as_str() == "tab"
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
        {
            // Keep focus trapped inside the open model picker popover until Esc/selection closes it.
            cx.stop_propagation();
            return;
        }
        let snap = self.client.snapshot();
        let empty_models = cst_client::ModelsSnapshot::default();
        let models = snap.models.as_deref().unwrap_or(&empty_models);
        let scoped = resolve_scoped_models(models);
        let (provider, id, _, _) = self.current_model_choice(&snap);
        let levels = super::model_picker::effective_thinking_levels(active_thinking_levels(
            models, &provider, &id,
        ));
        let count = match self.picker_page {
            ModelPickerPage::Main => 2,
            ModelPickerPage::Models => scoped.len(),
            ModelPickerPage::Thinking => levels.len(),
        };
        let step = resolve_menu_nav_key(
            event.keystroke.key.as_str(),
            event.keystroke.modifiers,
            event.is_held,
            self.picker_hi_idx,
            count,
            true,
        );
        match step {
            KbdMenuStep::Move(next) => {
                self.picker_hi_idx = next;
                self.picker_kbd_active = true;
                self.picker_last_pointer = Some(window.mouse_position());
            }
            KbdMenuStep::SubRight => {
                if self.picker_page != ModelPickerPage::Main {
                    return;
                }
                let index = self.picker_hi_idx.min(1);
                self.set_picker_page(if index == 0 {
                    ModelPickerPage::Models
                } else {
                    ModelPickerPage::Thinking
                });
                self.picker_kbd_active = true;
                self.picker_last_pointer = Some(window.mouse_position());
            }
            KbdMenuStep::BackLeft => {
                if self.picker_page == ModelPickerPage::Main {
                    return;
                }
                let back_idx = usize::from(self.picker_page == ModelPickerPage::Thinking);
                self.set_picker_page(ModelPickerPage::Main);
                self.picker_hi_idx = back_idx;
                self.picker_kbd_active = true;
                self.picker_last_pointer = Some(window.mouse_position());
            }
            KbdMenuStep::Activate(index) => {
                self.picker_kbd_active = true;
                self.picker_last_pointer = Some(window.mouse_position());
                match self.picker_page {
                    ModelPickerPage::Main => self.set_picker_page(if index == 0 {
                        ModelPickerPage::Models
                    } else {
                        ModelPickerPage::Thinking
                    }),
                    ModelPickerPage::Models => {
                        if let Some(model) = scoped.get(index) {
                            self.select_model(model.provider.clone(), model.id.clone(), cx);
                        }
                    }
                    ModelPickerPage::Thinking => {
                        if let Some(level) = levels.get(index) {
                            self.select_thinking(level.clone(), window, cx);
                        }
                    }
                }
            }
            KbdMenuStep::ReorderUp | KbdMenuStep::ReorderDown | KbdMenuStep::Ignore => return,
        }
        if self.picker_page == ModelPickerPage::Models {
            self.picker_scroll.scroll_to_item(self.picker_hi_idx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn select_model(&mut self, provider: String, model_id: String, cx: &mut Context<Self>) {
        if !self.picker_open
            || self.picker_page != ModelPickerPage::Models
            || self.model_change_pending
        {
            return;
        }
        let key = self.draft_key.clone();
        let sid = match &key {
            DraftKey::Session(id) => Some(id.clone()),
            DraftKey::NewSession => None,
        };
        if let Some(ref session_id) = sid {
            self.thinking_sync_seq = self.thinking_sync_seq.wrapping_add(1);
            self.latest_thinking_sync
                .insert(session_id.clone(), self.thinking_sync_seq);
        }
        let client = self.client.clone();
        // Synchronously enqueue on the per-session barrier before spawning so model selection,
        // thinking-level writes, and message sends execute in strict user order.
        let select_fut = client.begin_select_model(sid.clone(), provider.clone(), model_id.clone());
        // Only the accepted selection becomes a draft override. On error the old choice stays intact.
        self.model_change_pending = true;
        cx.spawn(async move |weak, cx| {
            let res = select_fut.await;
            if res.is_ok() {
                if let Some(ref session_id) = sid {
                    client.refresh_session_usage(session_id.clone());
                }
                let still_active =
                    client.with_workspace(|ws| ws.active_session_id() == sid.as_deref());
                if still_active {
                    let _ = client.refresh_models(sid).await;
                }
            }
            let _ = weak.update(cx, |this, cx| {
                this.model_change_pending = false;
                match res {
                    Ok(model) => {
                        let selected =
                            serde_json::from_value::<cst_client::ModelChoiceDto>(model).ok();
                        this.client.with_workspace_mut(|ws| {
                            let draft = ws.draft_model_mut(key.clone());
                            draft.selected_provider = Some(provider);
                            draft.selected_model_id = Some(model_id);
                            draft.selected_thinking_level = selected.and_then(|s| s.thinking_level);
                        });
                    }
                    Err(e) => cx.emit(ComposerHostEvent::ErrorMessage(e.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
        self.set_picker_page(ModelPickerPage::Main);
        cx.notify();
    }

    fn apply_thinking_level_selection(
        &mut self,
        key: DraftKey,
        level: String,
        cx: &mut Context<Self>,
    ) {
        let synced_rev = self.last_synced_edit_rev;
        let updated_rev = self.client.with_workspace_mut(|ws| {
            let was_synced = ws.draft_edit_revision(&key) == synced_rev;
            ws.draft_model_mut(key.clone()).selected_thinking_level = Some(level.clone());
            was_synced.then(|| ws.draft_edit_revision(&key))
        });
        if key == self.draft_key
            && let Some(rev) = updated_rev
        {
            self.last_synced_edit_rev = rev;
        }
        if let DraftKey::Session(sid) = key {
            self.enqueue_session_thinking_sync(sid, level, cx);
        }
    }

    fn enqueue_session_thinking_sync(
        &mut self,
        sid: String,
        level: String,
        cx: &mut Context<Self>,
    ) {
        self.thinking_sync_seq = self.thinking_sync_seq.wrapping_add(1);
        let seq = self.thinking_sync_seq;
        self.latest_thinking_sync.insert(sid.clone(), seq);
        let client = self.client.clone();
        let sync_fut = client.begin_set_session_thinking_level(sid.clone(), level.clone());
        cx.spawn(async move |weak, cx| {
            let res = sync_fut.await;
            let should_refresh = weak
                .update(cx, |this, cx| {
                    let is_latest = this.latest_thinking_sync.get(&sid) == Some(&seq);
                    match res {
                        Ok(val) => {
                            let superseded = val
                                .get("superseded")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false);
                            if superseded || !is_latest {
                                return false;
                            }
                            this.latest_thinking_sync.remove(&sid);
                            if let Some(actual) =
                                val.get("level").and_then(serde_json::Value::as_str)
                                && actual != level
                            {
                                let key = DraftKey::Session(sid.clone());
                                let synced_rev = this.last_synced_edit_rev;
                                let updated_rev = this.client.with_workspace_mut(|ws| {
                                    let was_synced = ws.draft_edit_revision(&key) == synced_rev;
                                    ws.draft_model_mut(key.clone()).selected_thinking_level =
                                        Some(actual.to_owned());
                                    was_synced.then(|| ws.draft_edit_revision(&key))
                                });
                                if key == this.draft_key
                                    && let Some(rev) = updated_rev
                                {
                                    this.last_synced_edit_rev = rev;
                                }
                                cx.notify();
                            }
                            this.client
                                .with_workspace(|ws| ws.active_session_id() == Some(sid.as_str()))
                        }
                        Err(e) => {
                            if is_latest {
                                this.latest_thinking_sync.remove(&sid);
                                let key = DraftKey::Session(sid.clone());
                                let synced_rev = this.last_synced_edit_rev;
                                let updated_rev = this.client.with_workspace_mut(|ws| {
                                    let matches_failed = ws.draft(&key).is_some_and(|d| {
                                        d.selected_thinking_level.as_deref() == Some(level.as_str())
                                    });
                                    if !matches_failed {
                                        return None;
                                    }
                                    let was_synced = ws.draft_edit_revision(&key) == synced_rev;
                                    ws.draft_model_mut(key.clone()).selected_thinking_level = None;
                                    was_synced.then(|| ws.draft_edit_revision(&key))
                                });
                                if key == this.draft_key
                                    && let Some(rev) = updated_rev
                                {
                                    this.last_synced_edit_rev = rev;
                                }
                                cx.emit(ComposerHostEvent::ErrorMessage(e.to_string()));
                                cx.notify();
                            }
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if should_refresh {
                let _ = client.refresh_models(Some(sid)).await;
                let _ = weak.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    pub fn cycle_thinking_level(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.picker_open
            || self.context_popover_open
            || self.completion.is_some()
            || !self.textarea.read(cx).focus_handle(cx).is_focused(window)
        {
            return false;
        }
        if self.model_change_pending {
            return true;
        }
        let marked = self
            .textarea
            .update(cx, |st, cx| {
                EntityInputHandler::marked_text_range(st, window, cx)
            })
            .is_some();
        if marked {
            return false;
        }
        let snap = self.client.snapshot();
        let (provider, model_id, _, cur_thinking) = self.current_model_choice(&snap);
        let empty_models = cst_client::ModelsSnapshot::default();
        let models_ref = snap.models.as_deref().unwrap_or(&empty_models);
        let levels = super::model_picker::effective_thinking_levels(active_thinking_levels(
            models_ref, &provider, &model_id,
        ));
        if levels.len() <= 1 {
            return true;
        }
        let next_idx = levels
            .iter()
            .position(|lv| lv == &cur_thinking)
            .map_or(0, |i| (i + 1) % levels.len());
        let next_level = levels[next_idx].clone();
        let key = self.draft_key.clone();
        self.apply_thinking_level_selection(key, next_level, cx);
        cx.notify();
        true
    }

    fn select_thinking(&mut self, level: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.picker_open
            || self.picker_page != ModelPickerPage::Thinking
            || self.model_change_pending
        {
            return;
        }
        let key = self.draft_key.clone();
        self.apply_thinking_level_selection(key, level, cx);
        self.set_picker_page(ModelPickerPage::Main);
        self.picker_hi_idx = 1;
        self.model_btn_focus.focus(window, cx);
        cx.notify();
    }

    fn update_completion_from_caret(&mut self, cx: &mut Context<Self>) {
        self.clear_completion();
        if self.picker_open || self.context_popover_open {
            return;
        }
        let st = self.textarea.read(cx);
        let content = st.content();
        let caret = st.cursor();
        let Some(text) = content.text().get(..caret) else {
            return;
        };
        let tokens = content.tokens();
        let overlaps_token = |start| {
            tokens
                .iter()
                .any(|span| span.range().start < caret && start < span.range().end)
        };

        let line_start = text.rfind('\n').map_or(0, |ix| ix + 1);
        let line = &text[line_start..];
        let trimmed = line.trim_start_matches(' ');
        let slash_start = caret - trimmed.len();
        if let Some(query) = trimmed.strip_prefix('/')
            && !query.contains(char::is_whitespace)
            && !overlaps_token(slash_start)
        {
            let query = query.to_ascii_lowercase();
            let snapshot = self.client.snapshot();
            let items: Vec<_> = SLASH_CATALOG
                .iter()
                .filter(|item| {
                    item.command != "/skill:pwsh"
                        || snapshot.commands.iter().any(|name| name == item.command)
                })
                .filter(|item| {
                    item.command[1..].contains(&query)
                        || item.short_label.to_ascii_lowercase().contains(&query)
                })
                .cloned()
                .collect();
            if !items.is_empty() {
                self.completion_source = Some((content, caret));
                self.completion_scroll = ScrollHandle::new();
                self.completion = Some(CompletionPopupState::Slash {
                    replace_range: slash_start..caret,
                    items,
                    selected_idx: 0,
                });
                return;
            }
        }

        if let Some(at) = text.rfind('@')
            && (at == 0 || text[..at].ends_with(char::is_whitespace))
            && !overlaps_token(at)
            && !text[at + 1..].contains(char::is_whitespace)
        {
            let query = text[at + 1..].to_owned();
            let sid = match &self.draft_key {
                DraftKey::Session(id) => Some(id.clone()),
                DraftKey::NewSession => None,
            };
            let client = self.client.clone();
            self.completion_source = Some((content, caret));
            self.file_search_task = Some(cx.spawn(async move |weak, cx| {
                let result = client.search_files(sid, query.clone()).await;
                let _ = weak.update(cx, |this, cx| {
                    this.file_search_task = None;
                    if let Ok(paths) = result
                        && !paths.is_empty()
                        && this.completion_is_current(cx)
                    {
                        this.completion_scroll = ScrollHandle::new();
                        this.completion = Some(CompletionPopupState::Files {
                            replace_range: at..caret,
                            query,
                            paths,
                            selected_idx: 0,
                        });
                    } else {
                        this.clear_completion();
                    }
                    cx.notify();
                });
            }));
        }
    }

    fn accept_selected_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_ime_composing(window, cx) || !self.completion_is_current(cx) {
            self.clear_completion();
            cx.notify();
            return;
        }
        self.completion_source = None;
        let Some(comp) = self.completion.take() else {
            return;
        };
        match comp {
            CompletionPopupState::Slash {
                replace_range,
                items,
                selected_idx,
            } => {
                let Some(spec) = items.get(selected_idx).cloned() else {
                    return;
                };
                if spec.command == "/context" {
                    // Clear `/context` trigger text and navigate directly to current session insights detail (`10 > V26ECG`)
                    self.textarea.update(cx, |st, cx| {
                        remove_range_preserving_tokens(st, replace_range, window, cx);
                    });
                    self.push_to_workspace(cx);
                    let sid = match &self.draft_key {
                        DraftKey::Session(sid) if !sid.is_empty() => Some(sid.clone()),
                        _ => None,
                    };
                    cx.emit(ComposerHostEvent::OpenSessionInsights(sid));
                    cx.notify();
                    return;
                }
                if let Some(nav) = spec.nav_target {
                    // Clear the `/tree` / `/export` / `/fork` trigger text and emit navigation
                    self.textarea.update(cx, |st, cx| {
                        remove_range_preserving_tokens(st, replace_range, window, cx);
                    });
                    self.push_to_workspace(cx);
                    cx.emit(ComposerHostEvent::NavigateSlashRoute(nav));
                    cx.notify();
                    return;
                }
                let tok =
                    UiInlineToken::new(spec.command, spec.command).with_label(spec.short_label);
                self.insert_inline_token_at(replace_range, tok, window, cx);
            }
            CompletionPopupState::Files {
                replace_range,
                paths,
                selected_idx,
                ..
            } => {
                let Some(path) = paths.get(selected_idx).cloned() else {
                    return;
                };
                let short_name = path.rsplit('/').next().unwrap_or(path.as_str()).to_owned();
                let token_text = format!("@{path}");
                let tok =
                    UiInlineToken::new(format!("file:{path}"), token_text).with_label(short_name);
                self.insert_inline_token_at(replace_range, tok, window, cx);
            }
        }
    }

    pub fn insert_inline_token_at(
        &mut self,
        replace_range: Range<usize>,
        token: UiInlineToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.textarea.update(cx, |st, cx| {
            let len = st.value().len();
            let end = replace_range.end.min(len);
            let start = replace_range.start.min(end);
            if st
                .replace_range_with_token(start..end, token, window, cx)
                .is_ok()
            {
                st.insert(" ", window, cx);
            }
        });
        self.push_to_workspace(cx);
        let fh = self.textarea.read(cx).presentation().focus_handle().clone();
        fh.focus(window, cx);
        cx.notify();
    }

    pub fn remove_inline_token_span(
        &mut self,
        span_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_ime_composing(window, cx) {
            return;
        }
        self.textarea.update(cx, |st, cx| {
            let content = st.content();
            let raw = content.text().to_string();
            if content
                .tokens()
                .iter()
                .any(|token| token.range() == span_range)
            {
                let mut remove_end = span_range.end;
                if raw[remove_end..].starts_with(' ') {
                    remove_end += 1;
                }
                let mut next_str = String::with_capacity(raw.len());
                next_str.push_str(&raw[..span_range.start]);
                next_str.push_str(&raw[remove_end..]);
                let mut rebuilt = InputContent::new(next_str);
                let removed_len = remove_end - span_range.start;
                for existing in content.tokens() {
                    if existing.range() == span_range {
                        continue;
                    }
                    let next_r = if existing.range().start >= remove_end {
                        (existing.range().start - removed_len)..(existing.range().end - removed_len)
                    } else {
                        existing.range()
                    };
                    if let Ok(updated) =
                        rebuilt.clone().with_token(next_r, existing.token().clone())
                    {
                        rebuilt = updated;
                    }
                }
                st.set_value(rebuilt, window, cx);
            }
        });
        self.push_to_workspace(cx);
        cx.notify();
    }

    pub fn attach_image_bytes(
        &mut self,
        bytes: Vec<u8>,
        file_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        let key = self.draft_key.clone();
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let bytes = crate::normalize_pasted_image_bytes(bytes)?;
                    let pool = client.with_workspace(|ws| ws.image_pool().clone());
                    let handle = pool.admit_image(bytes, file_name)?;
                    client.with_workspace_mut(|ws| ws.draft_mut(key).attach_image(handle))
                })
                .await;
            let _ = weak.update(cx, |_, cx| {
                if let Err(err) = res {
                    cx.emit(ComposerHostEvent::ErrorMessage(err.to_string()));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn attach_image_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            let client = self.client.clone();
            let key = self.draft_key.clone();
            cx.spawn(async move |weak, cx| {
                let (res, attempted_bytes) = cx
                    .background_executor()
                    .spawn(async move {
                        let bytes = match read_attachment_file(&path) {
                            Ok(b) => b,
                            Err(e) => return (Err(e), None),
                        };
                        let len = bytes.len();
                        let fname = path.file_name().and_then(|s| s.to_str()).map(str::to_owned);
                        let pool = client.with_workspace(|ws| ws.image_pool().clone());
                        let handle = match pool.admit_image(bytes, fname) {
                            Ok(h) => h,
                            Err(e) => return (Err(e), Some(len)),
                        };
                        (
                            client.with_workspace_mut(|ws| ws.draft_mut(key).attach_image(handle)),
                            Some(len),
                        )
                    })
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if let Err(err) = res {
                        let msg = err.to_string();
                        if let Some(hub) = this.client.collection_hub() {
                            cst_collect::emit_collected!(
                                hub,
                                cst_collect::EventDomain::Desktop,
                                cst_collect::SeverityLevel::Warn,
                                "desktop.attachment_rejected",
                                "桌面端图片附件校验未通过" => |d| d.with_attributes(
                                    cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                                        reject_reason: Some(msg.clone()),
                                        attachment_bytes: attempted_bytes.map(|n| n as u64),
                                        ..Default::default()
                                    })
                                )
                            );
                        }
                        cx.emit(ComposerHostEvent::ErrorMessage(msg));
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub fn remove_draft_image(&mut self, index: usize, cx: &mut Context<Self>) {
        let key = self.draft_key.clone();
        let mut removed_capture_id: Option<String> = None;
        self.last_synced_edit_rev = self.client.with_workspace_mut(|ws| {
            let d = ws.draft_mut(key.clone());
            if index < d.images.len() {
                let removed = d.images.remove(index);
                crate::workbench::image_viewer::evict_gpui_image_cache_handle(
                    removed.instance_id(),
                    cx,
                );
                removed_capture_id = removed.capture_id().map(str::to_owned);
            }
            ws.draft_edit_revision(&key)
        });
        if let Some(cid) = removed_capture_id {
            let client = self.client.clone();
            cx.spawn(async move |_, _| {
                let _ = client.delete_staged_capture(cid).await;
            })
            .detach();
        }
        cx.notify();
    }

    pub fn trigger_submit_from_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_ime_composing(window, cx) {
            let committed = window.finish_ime_composition();
            self.textarea.update(cx, |st, cx| {
                if let Some(text) = committed {
                    EntityInputHandler::replace_text_in_range(st, None, &text, window, cx);
                } else {
                    EntityInputHandler::unmark_text(st, window, cx);
                }
            });
            self.had_active_ime_mark = false;
        }
        self.trigger_submit(window, cx);
    }

    pub fn trigger_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting.is_some()
            || self.model_change_pending
            || self.is_voice_blocking_input()
            || self.is_ime_composing(window, cx)
            || matches!(&self.draft_key, DraftKey::Session(id)
                if self.client.with_workspace(|ws| ws.active_session_id() != Some(id.as_str())))
        {
            return;
        }
        self.clear_completion();
        if self.is_voice_polishing() {
            self.dispatch_voice_fsm(VoiceFsmEvent::Submitted, window, cx);
        }
        self.push_to_workspace(cx);

        // Handle direct `/shell` submission (typed or pasted without selecting from slash popup)
        let shell = self
            .client
            .with_workspace(|ws| ws.draft(&self.draft_key).and_then(shell_submission));
        if let Some(valid) = shell {
            if !valid {
                cx.emit(ComposerHostEvent::ErrorMessage(
                    "`/shell` 不接受参数，请直接输入 `/shell` 打开内置 Pwsh 7 终端。".into(),
                ));
                return;
            }
            let key = self.draft_key.clone();
            self.cancel_voice_all_inner(cx);
            self.client.with_workspace_mut(|ws| {
                ws.clear_draft_content(&key);
            });
            self.pull_from_workspace(window, cx);
            cx.emit(ComposerHostEvent::NavigateSlashRoute(
                SlashNavigationTarget::OpenPwshShell,
            ));
            cx.notify();
            return;
        }

        // Handle direct `/context` submission (typed or pasted without selecting from slash popup)
        let context_cmd = self
            .client
            .with_workspace(|ws| ws.draft(&self.draft_key).and_then(context_submission));
        if let Some(valid) = context_cmd {
            if !valid {
                cx.emit(ComposerHostEvent::ErrorMessage(
                    "`/context` 不接受参数，请直接输入 `/context` 查看当前会话上下文洞察。".into(),
                ));
                return;
            }
            let key = self.draft_key.clone();
            self.cancel_voice_all_inner(cx);
            self.client.with_workspace_mut(|ws| {
                ws.clear_draft_content(&key);
            });
            self.pull_from_workspace(window, cx);
            let sid = match &key {
                DraftKey::Session(sid) if !sid.is_empty() => Some(sid.clone()),
                _ => None,
            };
            cx.emit(ComposerHostEvent::OpenSessionInsights(sid));
            cx.notify();
            return;
        }

        // Handle `/compact` command token (with optional custom instructions) inside an active session directly
        let compact_instructions = self.client.with_workspace(|ws| {
            ws.draft(&self.draft_key).and_then(|d| {
                let has_compact_token = matches!(
                    d.tokens.as_slice(),
                    [DraftToken::Command { name, .. }] if name == "/compact"
                );
                (d.images.is_empty() && has_compact_token).then(|| {
                    let trimmed = d.text.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                })
            })
        });
        if let Some(instructions) = compact_instructions
            && let DraftKey::Session(sid) = self.draft_key.clone()
        {
            let key = self.draft_key.clone();
            self.cancel_voice_all_inner(cx);
            self.submitting = Some(key.clone());
            let draft = self.client.with_workspace_mut(|ws| ws.take_draft(&key));
            self.pull_from_workspace(window, cx);
            let client = self.client.clone();
            cx.spawn_in(window, async move |weak, cx| {
                let res = client.compact_session(sid, instructions).await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.submitting = None;
                    match res {
                        Ok(_) => {
                            cx.emit(ComposerHostEvent::TopNotice(
                                "已完成会话上下文压缩。".into(),
                            ));
                        }
                        Err(e) => {
                            this.client.with_workspace_mut(|ws| {
                                ws.restore_draft_if_empty(key, draft);
                            });
                            this.reconcile_external_draft_changes(window, cx);
                            cx.emit(ComposerHostEvent::ErrorMessage(e.to_string()));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        let is_empty = self.client.with_workspace(|ws| {
            ws.draft(&self.draft_key)
                .is_none_or(ComposerDraft::is_empty)
        });
        if is_empty {
            return;
        }

        let snap = self.client.snapshot();
        let (active_provider, _, _, resolved_thinking) = self.current_model_choice(&snap);

        let target_key = self.draft_key.clone();
        // Ensure the displayed default thinking level on the welcome screen is sent to
        // `POST /api/sessions` even when the user did not manually toggle the picker.
        if target_key == DraftKey::NewSession && resolved_thinking != "off" {
            self.client.with_workspace_mut(|ws| {
                let draft = ws.draft_model_mut(DraftKey::NewSession);
                if draft.selected_thinking_level.is_none() {
                    draft.selected_thinking_level = Some(resolved_thinking.clone());
                }
            });
        }
        self.cancel_voice_all_inner(cx);
        self.submitting = Some(target_key.clone());
        let client = self.client.clone();
        let submission = client.begin_submit_draft(target_key.clone());
        self.pull_from_workspace(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let submit_res = submission.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.submitting = None;
                if this.draft_key != target_key {
                    cx.notify();
                    return;
                }
                this.reconcile_external_draft_changes(window, cx);
                match submit_res {
                    Ok(outcome) => {
                        cx.emit(ComposerHostEvent::SubmittedToSession {
                            session_id: outcome.session_id,
                        });
                    }
                    Err(ClientError::CredentialsRequired { .. }) => {
                        cx.emit(ComposerHostEvent::MissingCredentials {
                            provider: active_provider,
                        });
                    }
                    Err(err) => {
                        // When `POST /api/sessions` already succeeded and bound the failed
                        // message to the new session's outbox before `POST /messages` failed,
                        // navigate into that session so the user can see and retry/edit it
                        // instead of remaining stranded on an empty welcome screen.
                        if target_key == DraftKey::NewSession
                            && let Some(created_sid) = this
                                .client
                                .with_workspace(|ws| ws.active_session_id().map(str::to_owned))
                            && this
                                .client
                                .with_outbox(|ob| !ob.session_items(&created_sid).is_empty())
                        {
                            cx.emit(ComposerHostEvent::SubmittedToSession {
                                session_id: created_sid,
                            });
                        }
                        cx.emit(ComposerHostEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(feature = "test-support")]
    pub fn has_pending_queue_edit(&self) -> bool {
        self.queue_pending.is_some()
    }

    #[cfg(feature = "test-support")]
    pub fn is_submitting(&self) -> bool {
        self.submitting.is_some() || self.model_change_pending
    }

    fn queue_snapshot(&self, sid: &str, raw: Option<&Value>) -> ParsedQueueSnapshot {
        let server = ParsedQueueSnapshot::from_json(raw);
        if let Some((_, receipt)) = self
            .queue_receipt
            .as_ref()
            .filter(|(key, queue)| sid == key && queue.version > server.version)
        {
            return receipt.clone();
        }
        server
    }

    fn mutate_queue(
        &mut self,
        sid: String,
        version: u64,
        mutation: QueueMutation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.draft_key != DraftKey::Session(sid.clone()) {
            return;
        }
        if self.queue_pending.is_some() {
            if let QueueMutation::Reorder(ids) = mutation
                && let Some((ref pending_sid, ref mut pending_queue)) = self.queue_pending
                && *pending_sid == sid
            {
                *pending_queue = QueueMutation::Reorder(ids.clone()).project(pending_queue.clone());
                self.pending_queue_reorder = Some((sid, ids));
                cx.notify();
            }
            return;
        }
        let snap = self.client.snapshot();
        let queue = self.queue_snapshot(
            &sid,
            snap.loaded_sessions
                .get(&sid)
                .and_then(|s| s.queue.as_ref()),
        );
        if queue.version != version {
            cx.notify();
            return;
        }
        self.queue_pending = Some((sid.clone(), mutation.project(queue)));
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = mutation.send(client, sid.clone(), version).await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.queue_pending = None;
                match result {
                    Ok(response) => {
                        if let Some(raw) = response.get("queue") {
                            this.queue_receipt =
                                Some((sid.clone(), ParsedQueueSnapshot::from_json(Some(raw))));
                        }
                        if let Some((next_sid, next_ids)) = this.pending_queue_reorder.take()
                            && next_sid == sid
                        {
                            let latest_snap = this.client.snapshot();
                            let latest_queue = this.queue_snapshot(
                                &next_sid,
                                latest_snap
                                    .loaded_sessions
                                    .get(&next_sid)
                                    .and_then(|s| s.queue.as_ref()),
                            );
                            if latest_queue.reorderable_ids() != next_ids {
                                this.mutate_queue(
                                    next_sid,
                                    latest_queue.version,
                                    QueueMutation::Reorder(next_ids),
                                    window,
                                    cx,
                                );
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        this.pending_queue_reorder = None;
                        if this
                            .queue_receipt
                            .as_ref()
                            .is_some_and(|(key, _)| key == &sid)
                        {
                            this.queue_receipt = None;
                        }
                        cx.emit(ComposerHostEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_attach_dialog(&self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from("选择图片附件")),
        });
        let origin = self.draft_key.clone();
        cx.spawn(async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.draft_key == origin
                        && this
                            .client
                            .with_workspace(|ws| ws.active_draft_key() == origin)
                    {
                        this.attach_image_paths(paths, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn toggle_context_popover(
        &mut self,
        _provider: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("context_popover");
        self.clear_completion();
        self.close_picker();
        self.context_popover_open = !self.context_popover_open;
        if self.context_popover_open {
            self.context_popover_open_epoch = self.context_popover_open_epoch.wrapping_add(1);
            self.context_prior_focus = window.focused(cx);
            self.context_btn_focus.focus(window, cx);
            if let DraftKey::Session(ref sid) = self.draft_key {
                self.client.refresh_session_usage(sid.clone());
            }
        } else {
            self.context_prior_focus = None;
        }
        cx.notify();
    }

    fn toggle_model_picker(&mut self, from_kbd: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.picker_open && self.is_narrow_recording(window) {
            return;
        }
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("model_picker");
        self.clear_completion();
        self.context_popover_open = false;
        self.context_prior_focus = None;
        if self.picker_open {
            self.close_picker();
        } else {
            self.picker_open = true;
            self.picker_open_epoch = self.picker_open_epoch.wrapping_add(1);
            self.set_picker_page(ModelPickerPage::Main);
            self.picker_kbd_active = from_kbd;
            self.picker_last_pointer = from_kbd.then(|| window.mouse_position());
            self.picker_prior_focus = window.focused(cx);
            self.model_btn_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn handle_queue_key(
        &mut self,
        sid: &str,
        queue: &ParsedQueueSnapshot,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if queue.items.is_empty() {
            return;
        }
        let cur_idx = self
            .queue_selected_id
            .as_deref()
            .and_then(|id| queue.items.iter().position(|item| item.id == id))
            .unwrap_or(0);
        let item = &queue.items[cur_idx];
        let queued_ids = queue.reorderable_ids();
        let slots = queue_item_action_slots(item, &queued_ids);
        let step = resolve_menu_nav_key(
            event.keystroke.key.as_str(),
            event.keystroke.modifiers,
            event.is_held,
            cur_idx,
            queue.items.len(),
            true,
        );
        match step {
            KbdMenuStep::Move(next) => {
                self.queue_selected_id = Some(queue.items[next].id.clone());
                self.queue_action = None;
                self.queue_kbd_active = true;
                self.queue_last_pointer = Some(window.mouse_position());
                cx.stop_propagation();
                cx.notify();
            }
            KbdMenuStep::SubRight => {
                if slots.is_empty() {
                    return;
                }
                let cur_pos = self
                    .queue_action
                    .and_then(|act| slots.iter().position(|&s| s == act));
                let next_a = match cur_pos {
                    None => 0,
                    Some(i) => (i + 1).min(slots.len() - 1),
                };
                self.queue_selected_id = Some(item.id.clone());
                self.queue_action = slots.get(next_a).copied();
                self.queue_kbd_active = true;
                self.queue_last_pointer = Some(window.mouse_position());
                cx.stop_propagation();
                cx.notify();
            }
            KbdMenuStep::BackLeft => {
                let cur_pos = self
                    .queue_action
                    .and_then(|act| slots.iter().position(|&s| s == act));
                let next_a = match cur_pos {
                    None | Some(0) => None,
                    Some(i) => slots.get(i - 1).copied(),
                };
                self.queue_selected_id = Some(item.id.clone());
                self.queue_action = next_a;
                self.queue_kbd_active = true;
                self.queue_last_pointer = Some(window.mouse_position());
                cx.stop_propagation();
                cx.notify();
            }
            KbdMenuStep::ReorderUp | KbdMenuStep::ReorderDown => {
                if let Some(pos) = queued_ids.iter().position(|id| id == &item.id) {
                    let target = if step == KbdMenuStep::ReorderUp {
                        pos.checked_sub(1)
                    } else {
                        (pos + 1 < queued_ids.len()).then_some(pos + 1)
                    };
                    if let Some(swap_pos) = target {
                        let mut next_ids = queued_ids.clone();
                        next_ids.swap(pos, swap_pos);
                        let next_slots = queue_item_action_slots(item, &next_ids);
                        // Preserve action identity across reorder; fall back to row if that action disappeared.
                        self.queue_action = self.queue_action.filter(|a| next_slots.contains(a));
                        self.queue_selected_id = Some(item.id.clone());
                        self.queue_kbd_active = true;
                        self.queue_last_pointer = Some(window.mouse_position());
                        self.mutate_queue(
                            sid.to_owned(),
                            queue.version,
                            QueueMutation::Reorder(next_ids),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                }
            }
            KbdMenuStep::Activate(_) => {
                let Some(act) = self.queue_action.filter(|a| slots.contains(a)) else {
                    self.queue_action = slots.first().copied();
                    if self.queue_action.is_some() {
                        self.queue_selected_id = Some(item.id.clone());
                        self.queue_kbd_active = true;
                        self.queue_last_pointer = Some(window.mouse_position());
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                };
                cx.stop_propagation();
                match act {
                    QueueRowAction::MoveUp => {
                        if let Some(pos) = queued_ids.iter().position(|id| id == &item.id)
                            && pos > 0
                        {
                            let mut next_ids = queued_ids.clone();
                            next_ids.swap(pos, pos - 1);
                            self.mutate_queue(
                                sid.to_owned(),
                                queue.version,
                                QueueMutation::Reorder(next_ids),
                                window,
                                cx,
                            );
                        }
                    }
                    QueueRowAction::MoveDown => {
                        if let Some(pos) = queued_ids.iter().position(|id| id == &item.id)
                            && pos + 1 < queued_ids.len()
                        {
                            let mut next_ids = queued_ids.clone();
                            next_ids.swap(pos, pos + 1);
                            self.mutate_queue(
                                sid.to_owned(),
                                queue.version,
                                QueueMutation::Reorder(next_ids),
                                window,
                                cx,
                            );
                        }
                    }
                    QueueRowAction::Steer => {
                        self.mutate_queue(
                            sid.to_owned(),
                            queue.version,
                            QueueMutation::Steer(item.id.clone()),
                            window,
                            cx,
                        );
                    }
                    QueueRowAction::Edit => {
                        if self.queue_pending.is_none()
                            && self.draft_key == DraftKey::Session(sid.to_owned())
                        {
                            cx.emit(ComposerHostEvent::RequestEditQueueItem {
                                session_id: sid.to_owned(),
                                item: item.clone(),
                                version: queue.version,
                            });
                        }
                    }
                    QueueRowAction::Delete => {
                        self.mutate_queue(
                            sid.to_owned(),
                            queue.version,
                            QueueMutation::Delete(item.id.clone()),
                            window,
                            cx,
                        );
                    }
                }
            }
            KbdMenuStep::Ignore => {
                if event.keystroke.key.as_str() == "tab"
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt
                    && !event.keystroke.modifiers.platform
                {
                    self.queue_kbd_active = false;
                }
            }
        }
    }

    pub fn sync_voice_settings(
        &mut self,
        settings: VoiceSettingsDto,
        config_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.voice_settings != settings || self.voice_config_error != config_error {
            let polish_invalidated = self.is_voice_polishing()
                && (!settings.ai_polish
                    || settings.polish_model != self.voice_settings.polish_model);
            self.voice_settings = settings;
            self.voice_config_error = config_error;
            if polish_invalidated
                || !self.voice_settings.enabled
                || self.voice_config_error.is_some()
            {
                self.cancel_voice_all(cx);
            }
            cx.notify();
        }
    }

    fn draft_key_label(key: &DraftKey) -> String {
        match key {
            DraftKey::NewSession => "new".to_owned(),
            DraftKey::Session(sid) => format!("session:{sid}"),
        }
    }

    fn next_voice_op_id(&mut self) -> VoiceOpId {
        self.voice_op_seq = self.voice_op_seq.wrapping_add(1).max(1);
        VoiceOpId::new(self.voice_op_seq).expect("non-zero voice op id")
    }

    pub fn is_voice_recording(&self) -> bool {
        matches!(self.voice_fsm, VoiceFsmState::Recording { .. })
    }

    pub fn is_voice_flushing(&self) -> bool {
        matches!(self.voice_fsm, VoiceFsmState::FlushingLocal { .. })
    }

    pub fn is_voice_polishing(&self) -> bool {
        matches!(self.voice_fsm, VoiceFsmState::Polishing { .. })
    }

    /// True while voice capture or local ASR flush is active: hides caret and locks Send.
    /// During cloud `Polishing`, caret is restored and Send is unlocked.
    pub fn is_voice_blocking_input(&self) -> bool {
        self.voice_fsm.blocks_submit()
    }

    pub fn is_voice_busy(&self) -> bool {
        !matches!(self.voice_fsm, VoiceFsmState::Idle)
    }

    fn snapshot_editor_utf16(&self, cx: &App) -> (String, usize, usize) {
        let st = self.textarea.read(cx);
        let text = st.content().text().to_string();
        let sel = st.selected_range();
        let start = utf8_to_utf16_offset(&text, sel.start);
        let end = utf8_to_utf16_offset(&text, sel.end);
        (text, start, end)
    }

    fn finish_ime_mark_if_ended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_ime_composing(window, cx) {
            return;
        }
        if let Some(pending) = self.pending_voice_commit.take() {
            self.finish_local_voice_commit(pending, window, cx);
        }
        let has_deferred_polish = matches!(
            &self.voice_fsm,
            VoiceFsmState::Polishing {
                deferred_result: Some(_),
                ..
            }
        );
        if self.had_active_ime_mark || has_deferred_polish {
            self.had_active_ime_mark = false;
            if self.is_voice_polishing() {
                let (editor_text, sel_start, sel_end) = self.snapshot_editor_utf16(cx);
                self.dispatch_voice_fsm(
                    VoiceFsmEvent::ImeCompositionEnded {
                        editor_text,
                        sel_start,
                        sel_end,
                    },
                    window,
                    cx,
                );
            }
        }
    }

    fn extract_context_prefix_before(&self, utf16_offset: usize, cx: &App) -> Option<String> {
        let content = self.textarea.read(cx).content();
        let raw = content.text().as_ref();
        let byte_end = utf16_to_utf8_offset(raw, utf16_offset).unwrap_or(0);
        if byte_end == 0 {
            return None;
        }
        // The editor stores command and file tokens as their full text, including local paths.
        let mut plain = String::new();
        let mut cursor = 0;
        for token in content.tokens() {
            let range = token.range();
            if range.start >= byte_end {
                break;
            }
            plain.push_str(&raw[cursor..range.start]);
            cursor = range.end.min(byte_end);
        }
        plain.push_str(&raw[cursor..byte_end]);
        let prefix = plain.trim();
        if prefix.is_empty() {
            return None;
        }
        // Send up to 512 chars so `cst-server` redacts multi-char credentials/BitLocker keys
        // across boundaries before truncating to the 120-char LLM context window.
        let chars: Vec<char> = prefix.chars().collect();
        let tail: String = if chars.len() > 512 {
            chars[chars.len() - 512..].iter().collect()
        } else {
            prefix.to_owned()
        };
        Some(tail)
    }

    fn clear_voice_textarea_decoration(&mut self, cx: &mut Context<Self>) {
        self.voice_settle_fade = None;
        self.textarea.update(cx, |st, cx| {
            if !st.decorations().is_empty() {
                st.set_decorations(Vec::new(), cx);
            }
        });
    }

    fn apply_pending_span_decoration(&mut self, span: &PendingPolishSpan, cx: &mut Context<Self>) {
        let secondary = DesktopThemeGlobal::current(cx).palette.text_secondary;
        self.voice_settle_fade = None;
        self.textarea.update(cx, |st, cx| {
            let text = st.content().text().to_string();
            let Some(start_b) = utf16_to_utf8_offset(&text, span.start) else {
                st.set_decorations(Vec::new(), cx);
                return;
            };
            let Some(end_b) = utf16_to_utf8_offset(&text, span.end) else {
                st.set_decorations(Vec::new(), cx);
                return;
            };
            if start_b < end_b {
                st.set_decorations(
                    vec![TextDecoration::new(
                        start_b..end_b,
                        HighlightStyle {
                            color: Some(secondary),
                            ..Default::default()
                        },
                    )],
                    cx,
                );
            } else {
                st.set_decorations(Vec::new(), cx);
            }
        });
    }

    fn start_voice_settle_fade(
        &mut self,
        start_byte: usize,
        end_byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if start_byte >= end_byte || !composer_motion_allowed(window, cx) {
            self.clear_voice_textarea_decoration(cx);
            return;
        }
        let secondary = DesktopThemeGlobal::current(cx).palette.text_secondary;
        self.voice_settle_fade = Some(VoiceSettleFade {
            start_byte,
            end_byte,
            started_at: Instant::now(),
        });
        self.textarea.update(cx, |st, cx| {
            st.set_decorations(
                vec![TextDecoration::new(
                    start_byte..end_byte,
                    HighlightStyle {
                        color: Some(secondary),
                        ..Default::default()
                    },
                )],
                cx,
            );
        });
    }

    fn record_voice_polish_telemetry(
        &self,
        event: &'static str,
        reason: VoicePolishReason,
        op_id: VoiceOpId,
        duration_ms: u64,
        raw_chars: usize,
    ) {
        self.client.record_voice_polish_event(
            event,
            reason.as_str(),
            Some(op_id.get()),
            duration_ms,
            raw_chars,
        );
    }

    fn reconcile_polishing_editor_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_voice_polishing() || self.voice_applying_edit {
            return;
        }
        let (cur_text, cur_sel_start, cur_sel_end) = self.snapshot_editor_utf16(cx);
        let Some((prev_text, prev_sel_start, prev_sel_end)) = self.voice_editor_snapshot.clone()
        else {
            self.voice_editor_snapshot = Some((cur_text, cur_sel_start, cur_sel_end));
            return;
        };
        if prev_text == cur_text {
            self.voice_editor_snapshot = Some((cur_text, cur_sel_start, cur_sel_end));
            return;
        }
        self.voice_editor_snapshot = Some((cur_text.clone(), cur_sel_start, cur_sel_end));
        self.dispatch_voice_fsm(
            VoiceFsmEvent::EditorEdited {
                prev_text,
                next_text: cur_text,
                prev_sel_start,
                prev_sel_end,
                next_sel_start: cur_sel_start,
                next_sel_end: cur_sel_end,
            },
            window,
            cx,
        );
    }

    fn dispatch_voice_fsm(
        &mut self,
        event: VoiceFsmEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = std::mem::replace(&mut self.voice_fsm, VoiceFsmState::Idle);
        let prev_span = prev.pending_span().cloned();
        let polish_duration_ms = self
            .voice_polish_started_at
            .map_or(0, |started| started.elapsed().as_millis() as u64);
        // A busy UI thread can process a late response before the timer callback.
        let event = match event {
            VoiceFsmEvent::PolishResponse { op_id, .. }
                if polish_duration_ms >= VOICE_POLISH_HARD_TIMEOUT_MS =>
            {
                VoiceFsmEvent::PolishTimeout4s { op_id }
            }
            other => other,
        };
        let (next, effects) = voice_fsm::transition(prev, event);
        self.voice_fsm = next;
        if !self.is_voice_recording() {
            if let Some(rec) = self.voice_recording.take() {
                rec.stream_stop.store(true, Ordering::Release);
                if let Some(handle) = rec.handle {
                    handle.cancel();
                }
            }
            self.voice_poll_task = None;
        }
        for effect in effects {
            self.execute_voice_fsm_effect(
                effect,
                prev_span.as_ref(),
                polish_duration_ms,
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn execute_voice_fsm_effect(
        &mut self,
        effect: VoiceFsmEffect,
        prev_span: Option<&PendingPolishSpan>,
        polish_duration_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match effect {
            VoiceFsmEffect::UpdateLivePreview { text } => {
                self.render_live_voice_preview(&text, window, cx);
            }
            VoiceFsmEffect::ClearLivePreview => {
                self.clear_voice_preview(cx);
            }
            VoiceFsmEffect::CancelStream { .. } => {
                self.voice_start_task = None;
                self.voice_poll_task = None;
                self.voice_stream_task = None;
                self.voice_stop_task = None;
            }
            VoiceFsmEffect::CommitFinalText { text, fade_settle } => {
                self.voice_live_span = None;
                self.voice_pending_segments.clear();
                self.voice_polish_started_at = None;
                self.voice_polish_task = None;
                self.voice_polish_timeout_task = None;
                self.voice_editor_snapshot = None;
                let (start_b, end_b) = self.insert_transcribed_text(&text, window, cx);
                if fade_settle {
                    self.start_voice_settle_fade(start_b, end_b, window, cx);
                } else {
                    self.clear_voice_textarea_decoration(cx);
                }
            }
            VoiceFsmEffect::CommitPendingSpanAndStartPolish {
                op_id,
                text,
                span,
                stream_id,
            } => {
                self.voice_live_span = None;
                self.voice_polish_started_at = Some(Instant::now());
                let context_prefix = self.extract_context_prefix_before(span.start, cx);
                let _ = self.insert_transcribed_text(&text, window, cx);
                let segments = std::mem::take(&mut self.voice_pending_segments);
                self.voice_editor_snapshot = Some(self.snapshot_editor_utf16(cx));
                self.apply_pending_span_decoration(&span, cx);
                self.start_cloud_polish_task(
                    op_id,
                    Self::draft_key_label(&self.draft_key),
                    text,
                    segments,
                    stream_id,
                    context_prefix,
                    window,
                    cx,
                );
            }
            VoiceFsmEffect::UpdatePendingSpan { span } => {
                self.apply_pending_span_decoration(&span, cx);
            }
            VoiceFsmEffect::ReplacePendingSpan {
                start,
                end,
                text,
                next_sel_start,
                next_sel_end,
                fade_settle,
            } => {
                self.voice_polish_started_at = None;
                self.voice_polish_task = None;
                self.voice_polish_timeout_task = None;
                self.voice_editor_snapshot = None;
                let mut replaced_bytes = None;
                self.voice_applying_edit = true;
                self.textarea.update(cx, |st, cx| {
                    let cur = st.content().text().to_string();
                    if let (Some(sb), Some(eb)) = (
                        utf16_to_utf8_offset(&cur, start),
                        utf16_to_utf8_offset(&cur, end),
                    ) && sb <= eb
                        && eb <= cur.len()
                    {
                        st.set_selected_range(sb..eb, cx);
                        st.replace(&text, window, cx);
                        let after = st.content().text().to_string();
                        let ns_b =
                            utf16_to_utf8_offset(&after, next_sel_start).unwrap_or(after.len());
                        let ne_b = utf16_to_utf8_offset(&after, next_sel_end).unwrap_or(ns_b);
                        st.set_selected_range(ns_b..ne_b.max(ns_b), cx);
                        replaced_bytes = Some((sb, sb + text.len()));
                    }
                });
                self.voice_applying_edit = false;
                self.push_to_workspace(cx);
                if let Some((sb, eb)) = replaced_bytes
                    && fade_settle
                {
                    self.start_voice_settle_fade(sb, eb, window, cx);
                } else {
                    self.clear_voice_textarea_decoration(cx);
                }
            }
            VoiceFsmEffect::SettlePendingSpanToPrimary { fade_settle } => {
                self.voice_polish_started_at = None;
                self.voice_polish_task = None;
                self.voice_polish_timeout_task = None;
                self.voice_editor_snapshot = None;
                if fade_settle
                    && let Some(span) = prev_span
                    && let Some((sb, eb)) = {
                        let cur = self.textarea.read(cx).content().text().to_string();
                        utf16_to_utf8_offset(&cur, span.start)
                            .zip(utf16_to_utf8_offset(&cur, span.end))
                    }
                {
                    self.start_voice_settle_fade(sb, eb, window, cx);
                } else {
                    self.clear_voice_textarea_decoration(cx);
                }
            }
            VoiceFsmEffect::AbortPolish { op_id, reason } => {
                self.voice_polish_started_at = None;
                self.voice_polish_task = None;
                self.voice_polish_timeout_task = None;
                self.voice_editor_snapshot = None;
                // `SettlePendingSpanToPrimary` always accompanies `AbortPolish` to settle styling
                // once; `Timeout4s` telemetry is emitted once by `LogFallback` to avoid duplicates.
                if reason != VoicePolishReason::Timeout4s {
                    let raw_chars = prev_span.map_or(0, |s| s.expected_text.chars().count());
                    self.record_voice_polish_telemetry(
                        "invalidated",
                        reason,
                        op_id,
                        polish_duration_ms,
                        raw_chars,
                    );
                }
            }
            VoiceFsmEffect::LogFallback { op_id, reason } => {
                // Server already logs server-side fallbacks (`no_provider`, `guard_rejected`,
                // `provider_error`, `short_bypass`, `disabled`); record client-originated ones once.
                if matches!(
                    reason,
                    VoicePolishReason::Timeout4s
                        | VoicePolishReason::NetworkError
                        | VoicePolishReason::FinalVerifyMismatch
                ) {
                    let ev_name = if reason == VoicePolishReason::Timeout4s {
                        "timeout"
                    } else {
                        "fallback"
                    };
                    let raw_chars = prev_span.map_or(0, |s| s.expected_text.chars().count());
                    self.record_voice_polish_telemetry(
                        ev_name,
                        reason,
                        op_id,
                        polish_duration_ms,
                        raw_chars,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_cloud_polish_task(
        &mut self,
        op_id: VoiceOpId,
        draft_key: String,
        raw_text: String,
        segments: Vec<String>,
        stream_id: Option<String>,
        context_prefix: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Strict local 4-second wall-clock hard deadline starting now.
        let deadline = self.voice_polish_started_at.unwrap_or_else(Instant::now)
            + Duration::from_millis(VOICE_POLISH_HARD_TIMEOUT_MS);
        self.voice_polish_timeout_task = Some(cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.dispatch_voice_fsm(VoiceFsmEvent::PolishTimeout4s { op_id }, window, cx);
            });
        }));

        let client = self.client.clone();
        let req = VoicePolishRequestDto {
            raw_text,
            segments,
            stream_id,
            context_prefix,
            op_id: Some(op_id.get()),
        };
        self.voice_polish_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let res = client.polish_voice(req).await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !matches!(&this.voice_fsm, VoiceFsmState::Polishing { op_id: current, draft_key: key, .. }
                    if *current == op_id && *key == draft_key) {
                    return;
                }
                this.voice_polish_task = None;
                // Cancel the 4s local deadline once the cloud response has arrived so an
                // IME-deferred result is never killed while the user finishes selecting text.
                this.voice_polish_timeout_task = None;
                let (editor_text, sel_start, sel_end) = this.snapshot_editor_utf16(cx);
                let ime_composing = this.is_ime_composing(window, cx);
                let (polished_text, fallback_reason) = match res {
                    Ok(resp) if resp.polished && !resp.text.trim().is_empty() => {
                        (Some(resp.text), None)
                    }
                    Ok(resp) => (
                        None,
                        Some(parse_polish_reason(resp.fallback_reason.as_deref())),
                    ),
                    Err(err) => {
                        let msg = err.to_string();
                        let reason = if msg.contains("超时")
                            || msg.to_ascii_lowercase().contains("timeout")
                        {
                            VoicePolishReason::Timeout4s
                        } else {
                            VoicePolishReason::NetworkError
                        };
                        (None, Some(reason))
                    }
                };
                this.dispatch_voice_fsm(
                    VoiceFsmEvent::PolishResponse {
                        op_id,
                        draft_key,
                        polished_text,
                        fallback_reason,
                        editor_text,
                        sel_start,
                        sel_end,
                        ime_composing,
                    },
                    window,
                    cx,
                );
            });
        }));
    }

    fn finish_local_voice_commit(
        &mut self,
        pending: PendingVoiceLocalCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.voice_pending_segments = pending.segments;
        let (_, _, anchor_u16) = self.snapshot_editor_utf16(cx);
        let can_polish = self.voice_settings.ai_polish && !should_bypass_polish(&pending.raw_text);
        if pending.is_cutoff {
            self.dispatch_voice_fsm(
                VoiceFsmEvent::StopCutoff {
                    op_id: pending.op_id,
                    anchor_offset: anchor_u16,
                    can_polish,
                },
                window,
                cx,
            );
        } else {
            self.dispatch_voice_fsm(
                VoiceFsmEvent::LocalFinished {
                    op_id: pending.op_id,
                    raw_text: pending.raw_text,
                    speculative_polished: pending.speculative_polished,
                    anchor_offset: anchor_u16,
                    can_polish,
                },
                window,
                cx,
            );
        }
    }

    /// Cancels all in-flight voice work (active WASAPI capture, pending open, background stop,
    /// transcription, and cloud polish HTTP request) and bumps `voice_op_seq` so late callbacks
    /// from a previous draft or cancelled attempt can never open the mic or mutate text.
    fn cancel_voice_all_inner(&mut self, cx: &mut Context<Self>) -> bool {
        self.voice_op_seq = self.voice_op_seq.wrapping_add(1);
        self.voice_start_task = None;
        self.voice_poll_task = None;
        self.voice_stream_task = None;
        self.voice_stop_task = None;
        self.voice_polish_started_at = None;
        self.voice_polish_task = None;
        self.voice_polish_timeout_task = None;
        self.voice_editor_snapshot = None;
        self.voice_pending_segments.clear();
        self.clear_voice_preview(cx);
        self.clear_voice_textarea_decoration(cx);
        self.pending_voice_commit = None;
        if let Some(rec) = self.voice_recording.take() {
            rec.stream_stop.store(true, Ordering::Release);
            if let Some(handle) = rec.handle {
                handle.cancel();
            }
        }
        let old = std::mem::replace(&mut self.voice_fsm, VoiceFsmState::Idle);
        !matches!(old, VoiceFsmState::Idle)
    }

    /// Stops incremental capture during `Recording` (triggered by `■` button or `Esc`):
    /// preserves already-recognized text and enters `Polishing` if non-empty.
    pub fn stop_voice_cutoff(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let VoiceFsmState::Recording {
            op_id, live_text, ..
        } = &self.voice_fsm
        else {
            return false;
        };
        let op_id = *op_id;
        let live_text = live_text.clone();
        self.voice_start_task = None;
        self.voice_poll_task = None;
        self.voice_stream_task = None;
        self.voice_stop_task = None;
        if let Some(rec) = self.voice_recording.take() {
            rec.stream_stop.store(true, Ordering::Release);
            if let Some(handle) = rec.handle {
                handle.cancel();
            }
        }
        if self.is_ime_composing(window, cx) && !live_text.trim().is_empty() {
            self.clear_voice_preview(cx);
            self.pending_voice_commit = Some(PendingVoiceLocalCommit {
                op_id,
                raw_text: live_text,
                segments: Vec::new(),
                speculative_polished: None,
                is_cutoff: true,
            });
            return true;
        }
        let (_, _, anchor_u16) = self.snapshot_editor_utf16(cx);
        let can_polish = self.voice_settings.ai_polish && !should_bypass_polish(&live_text);
        self.dispatch_voice_fsm(
            VoiceFsmEvent::StopCutoff {
                op_id,
                anchor_offset: anchor_u16,
                can_polish,
            },
            window,
            cx,
        );
        true
    }

    pub fn cancel_voice_recording(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_voice_recording() {
            self.revert_live_voice_span(cx);
            let _ = self.cancel_voice_all_inner(cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn cancel_voice_active(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_voice_busy() {
            self.revert_live_voice_span(cx);
            let _ = self.cancel_voice_all_inner(cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn cancel_voice_all(&mut self, cx: &mut Context<Self>) -> bool {
        if self.cancel_voice_all_inner(cx) {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Invoked by focused window hotkey press (`RAlt` or custom hotkey).
    pub fn handle_voice_hotkey_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_ime_composing(window, cx) || !self.voice_settings.enabled {
            return;
        }
        match self.voice_settings.trigger_mode {
            VoiceTriggerModeDto::Hold => {
                if let Some(rec) = self.voice_recording.as_ref()
                    && !rec.started_by_hotkey_hold
                {
                    self.stop_voice_and_transcribe(window, cx);
                    return;
                }
                if self.is_voice_busy() {
                    return;
                }
                self.start_voice_or_prompt_missing(true, window, cx);
            }
            VoiceTriggerModeDto::Toggle => {
                if self.is_voice_recording() {
                    self.stop_voice_and_transcribe(window, cx);
                } else if !self.is_voice_busy() {
                    self.start_voice_or_prompt_missing(false, window, cx);
                }
            }
        }
    }

    /// Invoked by focused window hotkey release (stops recording or aborts pending open when
    /// initiated in hold mode).
    pub fn handle_voice_hotkey_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .voice_recording
            .as_ref()
            .is_some_and(|rec| rec.started_by_hotkey_hold)
        {
            self.stop_voice_and_transcribe(window, cx);
        }
    }

    fn trigger_voice_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.voice_fsm {
            VoiceFsmState::Recording { .. } => {
                self.stop_voice_and_transcribe(window, cx);
            }
            VoiceFsmState::FlushingLocal { .. } | VoiceFsmState::Polishing { .. } => {
                // Non-interruptible during local flush and cloud text polish.
            }
            VoiceFsmState::Idle => {
                if !self.voice_settings.enabled {
                    cx.emit(ComposerHostEvent::TopNotice(
                        "语音输入已在设置中关闭，可在「设置 · 语音输入」开启。".into(),
                    ));
                    return;
                }
                self.start_voice_or_prompt_missing(false, window, cx);
            }
        }
    }

    fn voice_package_notice(pkg: &cst_client::VoicePackageStatusDto) -> Option<ComposerHostEvent> {
        if pkg.installed {
            return None;
        }
        Some(match pkg.state {
            VoicePackageStateDto::Checking
            | VoicePackageStateDto::Downloading
            | VoicePackageStateDto::Verifying => {
                ComposerHostEvent::TopNotice("语音输入包正在准备中，请等待安装完成后使用。".into())
            }
            _ => ComposerHostEvent::VoicePackNotInstalled,
        })
    }

    fn finish_voice_start_step(
        &mut self,
        id: VoiceOpId,
        origin: &DraftKey,
        active: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.voice_op_seq != id.get()
            || !self.voice_recording.as_ref().is_some_and(|rec| {
                rec.op_id == id && rec.draft_key == *origin && rec.handle.is_none()
            })
            || !matches!(&self.voice_fsm, VoiceFsmState::Recording { op_id, .. } if *op_id == id)
        {
            return false;
        }
        self.voice_start_task = None;
        if !active
            || self.draft_key != *origin
            || !self.voice_settings.enabled
            || self.client.snapshot().channel_mode == cst_client::ChannelModeDto::WebActive
        {
            self.voice_recording = None;
            self.voice_fsm = VoiceFsmState::Idle;
            cx.notify();
            return false;
        }
        true
    }

    fn enter_recording_shell(
        &mut self,
        started_by_hotkey_hold: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (VoiceOpId, DraftKey) {
        self.cancel_voice_all_inner(cx);
        let op_id = self.next_voice_op_id();
        let origin_draft = self.draft_key.clone();
        let initial_bars = if cx.reduce_motion() {
            VOICE_REDUCE_MOTION_BARS
        } else {
            [0.0; VOICE_WAVE_BAR_COUNT]
        };
        self.voice_rail_last_secs = 0;
        self.voice_rail_last_bars = initial_bars;
        self.voice_recording = Some(Box::new(VoiceRecordingState {
            op_id,
            draft_key: origin_draft.clone(),
            started_at: Instant::now(),
            handle: None,
            bars: initial_bars,
            elapsed_secs: 0,
            started_by_hotkey_hold,
            stream_stop: Arc::new(AtomicBool::new(false)),
        }));
        self.dispatch_voice_fsm(
            VoiceFsmEvent::StartRecording {
                op_id,
                draft_key: Self::draft_key_label(&origin_draft),
                started_by_hold: started_by_hotkey_hold,
            },
            window,
            cx,
        );
        (op_id, origin_draft)
    }

    fn start_voice_or_prompt_missing(
        &mut self,
        started_by_hotkey_hold: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_voice_busy() {
            return;
        }
        if let Some(message) = &self.voice_config_error {
            cx.emit(ComposerHostEvent::ErrorMessage(message.clone()));
            return;
        }
        let pkg_opt = self.client.snapshot().voice_package_status.clone();

        if let Some(pkg) = pkg_opt {
            if let Some(notice) = Self::voice_package_notice(&pkg) {
                cx.emit(notice);
                return;
            }
            let (op_id, origin_draft) =
                self.enter_recording_shell(started_by_hotkey_hold, window, cx);
            self.spawn_wasapi_open(op_id, origin_draft, started_by_hotkey_hold, window, cx);
            cx.notify();
            return;
        }

        // Uncached package status: enter recording rail immediately and verify asynchronously.
        let (op_id, origin_draft) = self.enter_recording_shell(started_by_hotkey_hold, window, cx);
        let client = self.client.clone();
        self.voice_start_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let res = client.get_voice_settings().await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.finish_voice_start_step(
                    op_id,
                    &origin_draft,
                    window.is_window_active(),
                    cx,
                ) {
                    return;
                }
                if started_by_hotkey_hold
                    && is_standalone_modifier_hotkey(&this.voice_settings.hotkey)
                    && !modifier_down(&this.voice_settings.hotkey, false)
                {
                    this.voice_recording = None;
                    this.voice_fsm = VoiceFsmState::Idle;
                    cx.notify();
                    return;
                }
                match res {
                    Ok(payload) => {
                        if let Some(error) = payload.get("configError").and_then(Value::as_str) {
                            this.voice_recording = None;
                            this.voice_fsm = VoiceFsmState::Idle;
                            cx.emit(ComposerHostEvent::ErrorMessage(error.to_owned()));
                            cx.notify();
                            return;
                        }
                        if payload
                            .pointer("/settings/enabled")
                            .and_then(Value::as_bool)
                            == Some(false)
                        {
                            this.voice_recording = None;
                            this.voice_fsm = VoiceFsmState::Idle;
                            cx.notify();
                            return;
                        }
                        let snap = this.client.snapshot();
                        let pkg = snap
                            .voice_package_status
                            .as_deref()
                            .cloned()
                            .unwrap_or_default();
                        if let Some(notice) = Self::voice_package_notice(&pkg) {
                            this.voice_recording = None;
                            this.voice_fsm = VoiceFsmState::Idle;
                            cx.emit(notice);
                        } else {
                            this.spawn_wasapi_open(
                                op_id,
                                origin_draft,
                                started_by_hotkey_hold,
                                window,
                                cx,
                            );
                        }
                    }
                    Err(_) => {
                        // Silent exit on probe error.
                        this.voice_recording = None;
                        this.voice_fsm = VoiceFsmState::Idle;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn spawn_wasapi_open(
        &mut self,
        op_id: VoiceOpId,
        origin_draft: DraftKey,
        started_by_hotkey_hold: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dev_id = self
            .voice_settings
            .effective_desktop_microphone_id()
            .to_owned();
        let dev_opt = (!dev_id.is_empty()).then_some(dev_id);
        self.voice_start_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let open_res = cx
                .background_executor()
                .spawn(async move { crate::voice::audio::start_capture(dev_opt.as_deref(), true) })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.finish_voice_start_step(
                    op_id,
                    &origin_draft,
                    window.is_window_active(),
                    cx,
                ) {
                    if let Ok(handle) = open_res {
                        handle.cancel();
                    }
                    return;
                }

                let hold_released = started_by_hotkey_hold
                    && is_standalone_modifier_hotkey(&this.voice_settings.hotkey)
                    && !modifier_down(&this.voice_settings.hotkey, false);

                match open_res {
                    Ok(handle) => {
                        if hold_released {
                            handle.cancel();
                            this.voice_recording = None;
                            this.voice_fsm = VoiceFsmState::Idle;
                            cx.notify();
                            return;
                        }
                        let meter = handle.meter();
                        let live_pcm16 = handle.live_pcm16();
                        let stream_stop = Arc::new(AtomicBool::new(false));
                        let initial_bars = if cx.reduce_motion() {
                            VOICE_REDUCE_MOTION_BARS
                        } else {
                            [0.0; VOICE_WAVE_BAR_COUNT]
                        };
                        this.voice_rail_last_secs = 0;
                        this.voice_rail_last_bars = initial_bars;
                        this.voice_recording = Some(Box::new(VoiceRecordingState {
                            op_id,
                            draft_key: origin_draft.clone(),
                            started_at: Instant::now(),
                            handle: Some(handle),
                            bars: initial_bars,
                            elapsed_secs: 0,
                            started_by_hotkey_hold,
                            stream_stop: Arc::clone(&stream_stop),
                        }));
                        let stream_client = this.client.clone();
                        this.voice_stream_task =
                            Some(cx.spawn_in(window, async move |weak, cx| {
                                let result = async {
                                    let Some(stream) = stream_client.start_voice_stream().await?
                                    else {
                                        return Ok(None);
                                    };
                                    let sid = stream.id().to_owned();
                                    let _ = weak.update_in(cx, |this, window, cx| {
                                        if this.voice_op_seq == op_id.get() {
                                            this.dispatch_voice_fsm(
                                                VoiceFsmEvent::StreamReady {
                                                    op_id,
                                                    stream_id: sid,
                                                },
                                                window,
                                                cx,
                                            );
                                        }
                                    });
                                    while !stream_stop.load(Ordering::Acquire) {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(180))
                                            .await;
                                        if stream_stop.load(Ordering::Acquire) {
                                            break;
                                        }
                                        let chunk = drain_pcm16_buffer(&live_pcm16, 3200);
                                        if chunk.is_empty() {
                                            continue;
                                        }
                                        let resp = stream
                                            .push(chunk, crate::voice::audio::TARGET_SAMPLE_RATE)
                                            .await?;
                                        // Stop can transfer this task to the finalizer during the RPC.
                                        // The worker consumed this chunk; skip only its preview.
                                        if stream_stop.load(Ordering::Acquire) {
                                            break;
                                        }
                                        let _ = weak.update_in(cx, |this, window, cx| {
                                            if this.voice_op_seq == op_id.get()
                                                && this.is_voice_recording()
                                            {
                                                this.dispatch_voice_fsm(
                                                    VoiceFsmEvent::PartialTranscript {
                                                        op_id,
                                                        text: resp.text,
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    }
                                    Ok(Some(stream))
                                }
                                .await;
                                if result.is_err() {
                                    let _ = weak.update_in(cx, |this, window, cx| {
                                        if this.voice_op_seq == op_id.get()
                                            && this.is_voice_recording()
                                        {
                                            this.dispatch_voice_fsm(
                                                VoiceFsmEvent::CaptureFailed { op_id },
                                                window,
                                                cx,
                                            );
                                        }
                                    });
                                }
                                result
                            }));
                        this.voice_poll_task = Some(cx.spawn_in(window, async move |weak, cx| {
                            loop {
                                cx.background_executor()
                                    .timer(Duration::from_millis(64))
                                    .await;
                                let level = meter.level();
                                let keep_going = weak.update_in(cx, |this, window, cx| {
                                    let animate_wave = composer_motion_allowed(window, cx);
                                    let (term, changed, snap_secs, snap_bars) = if let Some(rec) =
                                        this.voice_recording.as_mut()
                                        && rec.op_id == op_id
                                        && let Some(ref handle) = rec.handle
                                    {
                                        let next_secs = handle.elapsed().as_secs();
                                        let sec_changed = next_secs != rec.elapsed_secs;
                                        rec.elapsed_secs = next_secs;
                                        if animate_wave {
                                            rec.bars.copy_within(1.., 0);
                                            rec.bars[VOICE_WAVE_BAR_COUNT - 1] = level;
                                        }
                                        (
                                            handle.terminal_reason(),
                                            animate_wave
                                                || (sec_changed
                                                    && window.is_window_active()
                                                    && window.is_visible()),
                                            rec.elapsed_secs,
                                            rec.bars,
                                        )
                                    } else {
                                        return false;
                                    };
                                    this.voice_rail_last_secs = snap_secs;
                                    this.voice_rail_last_bars = snap_bars;
                                    if let Some(reason) = term {
                                        match reason {
                                            CaptureEndReason::MaxDurationReached => {
                                                cx.emit(ComposerHostEvent::TopNotice(
                                                    "已达到单次 10 分钟录音上限，已自动停止录音。"
                                                        .into(),
                                                ));
                                                this.stop_voice_and_transcribe(window, cx);
                                            }
                                            CaptureEndReason::SilenceTimeout => {
                                                cx.emit(ComposerHostEvent::TopNotice(
                                                    "连续 1 分钟未检测到语音输入，已自动停止录音。"
                                                        .into(),
                                                ));
                                                this.stop_voice_and_transcribe(window, cx);
                                            }
                                            CaptureEndReason::DeviceError(_) => {
                                                // Silent exit on capture device error.
                                                this.dispatch_voice_fsm(
                                                    VoiceFsmEvent::CaptureFailed { op_id },
                                                    window,
                                                    cx,
                                                );
                                            }
                                        }
                                        return false;
                                    }
                                    if changed {
                                        cx.notify();
                                    }
                                    true
                                });
                                if !matches!(keep_going, Ok(true)) {
                                    break;
                                }
                            }
                        }));
                        cx.notify();
                    }
                    Err(_) => {
                        // Silent exit when microphone fails to open.
                        this.voice_recording = None;
                        this.voice_fsm = VoiceFsmState::Idle;
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn stop_voice_and_transcribe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.voice_poll_task = None;
        let Some(rec) = self.voice_recording.take() else {
            return;
        };
        let VoiceRecordingState {
            op_id,
            draft_key,
            handle,
            stream_stop,
            ..
        } = *rec;
        stream_stop.store(true, Ordering::Release);
        let Some(handle) = handle else {
            // Stopped before WASAPI capture opened: silently cancel back to idle.
            self.voice_op_seq = self.voice_op_seq.wrapping_add(1);
            self.voice_start_task = None;
            self.voice_fsm = VoiceFsmState::Idle;
            self.revert_live_voice_span(cx);
            cx.notify();
            return;
        };
        let stream_task = self.voice_stream_task.take();
        let join = handle.signal_stop_and_take_join();
        let client = self.client.clone();
        self.dispatch_voice_fsm(VoiceFsmEvent::StopNormal { op_id }, window, cx);
        self.voice_stop_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let audio = cx
                .background_executor()
                .spawn(async move { join?.join().ok()?.ok() })
                .await;
            let result = async {
                let audio = audio.filter(|a| a.duration_ms >= 250)?;
                match stream_task?.await.ok()? {
                    Some(stream) => {
                        let out = stream.finish(audio.pcm16_le, audio.sample_rate).await.ok()?;
                        out.speech_detected.then_some((out.text, out.segments, out.speculative_polished))
                    }
                    None => {
                        let mut texts = Vec::new();
                        let mut segments = Vec::new();
                        for chunk in audio.offline_chunks() {
                            let out = client.transcribe_voice_pcm16(chunk.to_vec(), audio.sample_rate).await.ok()?;
                            if out.speech_detected && !out.text.is_empty() {
                                texts.push(out.text);
                                segments.extend(out.segments);
                            }
                        }
                        Some((texts.join(" "), segments, None))
                    }
                }
            }
            .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.voice_op_seq != op_id.get()
                    || this.draft_key != draft_key
                    || !matches!(&this.voice_fsm, VoiceFsmState::FlushingLocal { op_id: id, .. } if *id == op_id)
                {
                    return;
                }
                this.voice_stop_task = None;
                let (raw_text, segments, speculative_polished) = result.unwrap_or_default();
                if this.is_ime_composing(window, cx) {
                    this.clear_voice_preview(cx);
                    if !raw_text.is_empty() {
                        this.pending_voice_commit = Some(PendingVoiceLocalCommit {
                            op_id,
                            raw_text,
                            segments,
                            speculative_polished,
                            is_cutoff: false,
                        });
                    } else {
                        this.dispatch_voice_fsm(
                            VoiceFsmEvent::LocalFinished {
                                op_id,
                                raw_text: String::new(),
                                speculative_polished: None,
                                anchor_offset: 0,
                                can_polish: false,
                            },
                            window,
                            cx,
                        );
                    }
                    return;
                }
                this.finish_local_voice_commit(
                    PendingVoiceLocalCommit {
                        op_id,
                        raw_text,
                        segments,
                        speculative_polished,
                        is_cutoff: false,
                    },
                    window,
                    cx,
                );
            });
        }));
        cx.notify();
    }

    fn clear_voice_preview(&mut self, cx: &mut Context<Self>) {
        if self.voice_live_span.take().is_some() {
            cx.notify();
        }
    }

    fn render_live_voice_preview(
        &mut self,
        next_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_ime_composing(window, cx) {
            self.clear_voice_preview(cx);
            return;
        }
        let editor = self.textarea.read(cx);
        if next_text.is_empty() || !editor.selected_range().is_empty() {
            self.clear_voice_preview(cx);
            return;
        }
        let anchor = editor.cursor();
        let content = editor.content();
        if self
            .voice_live_span
            .as_ref()
            .is_some_and(|span| span.start_byte == anchor && span.inserted == next_text)
        {
            return;
        }
        let secondary = DesktopThemeGlobal::current(cx).palette.text_secondary;
        let preview = match self.voice_live_span.take() {
            Some(span) => span.preview,
            None => cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8)),
        };
        // Use the editor's token-aware insert so chip offsets match the final edit,
        // and render the live streaming segment in `$text-secondary`.
        preview.update(cx, |st, cx| {
            st.set_value(content, window, cx);
            st.set_selected_range(anchor..anchor, cx);
            st.insert(next_text, window, cx);
            st.set_decorations(
                vec![TextDecoration::new(
                    anchor..anchor + next_text.len(),
                    HighlightStyle {
                        color: Some(secondary),
                        ..Default::default()
                    },
                )],
                cx,
            );
        });
        self.voice_live_span = Some(LiveVoiceSpan {
            preview,
            start_byte: anchor,
            inserted: next_text.to_owned(),
        });
        cx.notify();
    }

    fn revert_live_voice_span(&mut self, cx: &mut Context<Self>) {
        if self.voice_live_span.take().is_some() {
            cx.notify();
        }
    }

    fn insert_transcribed_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (usize, usize) {
        let focus_editor = self.voice_btn_focus.is_focused(window);
        let mut inserted_span = (0usize, 0usize);
        self.voice_applying_edit = true;
        self.textarea.update(cx, |st, cx| {
            let start_b = st.selected_range().end;
            st.set_selected_range(start_b..start_b, cx);
            st.insert(text, window, cx);
            inserted_span = (start_b, start_b + text.len());
            if focus_editor {
                st.focus(window, cx);
            }
        });
        self.voice_applying_edit = false;
        self.push_to_workspace(cx);
        cx.notify();
        inserted_span
    }

    fn trigger_region_capture(&mut self, cx: &mut Context<Self>) {
        let dark_mode = crate::theme::DesktopThemeGlobal::current(cx)
            .palette
            .mode
            .is_dark();
        let client = self.client.clone();
        let origin_draft_key = match &self.draft_key {
            DraftKey::NewSession => "new".to_owned(),
            DraftKey::Session(sid) => format!("session:{sid}"),
        };
        cx.spawn(async move |weak, cx| {
            if let Err(err) = client
                .trigger_capture("region", true, dark_mode, Some(origin_draft_key))
                .await
            {
                let _ = weak.update(cx, |_, cx| {
                    cx.emit(ComposerHostEvent::ErrorMessage(err.to_string()));
                });
            }
        })
        .detach();
    }

    fn footer_focused_slot(&self, window: &Window) -> Option<usize> {
        if self.attach_btn_focus.is_focused(window) {
            Some(0)
        } else if self.capture_btn_focus.is_focused(window) {
            Some(1)
        } else if self.voice_btn_focus.is_focused(window) {
            Some(2)
        } else if self.context_btn_focus.is_focused(window) {
            Some(3)
        } else if self.model_btn_focus.is_focused(window) {
            Some(4)
        } else if self.send_btn_focus.is_focused(window) {
            Some(5)
        } else {
            None
        }
    }

    fn handle_footer_key(
        &mut self,
        provider: String,
        abort_session_id: Option<String>,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker_open || self.context_popover_open {
            return;
        }
        let Some(cur_slot) = self.footer_focused_slot(window) else {
            return;
        };
        let mut active_slots: Vec<(usize, &FocusHandle)> = Vec::with_capacity(6);
        if !self.is_voice_recording() {
            active_slots.push((0, &self.attach_btn_focus));
            active_slots.push((1, &self.capture_btn_focus));
        }
        active_slots.push((2, &self.voice_btn_focus));
        let narrow_recording = self.is_voice_recording() && {
            let measured = self.composer_card_width.get();
            let eff_w = if measured > 0.0 {
                measured
            } else {
                f32::from(window.viewport_size().width)
            };
            eff_w < 520.0
        };
        if !narrow_recording {
            active_slots.push((3, &self.context_btn_focus));
            active_slots.push((4, &self.model_btn_focus));
        }
        if !self.is_voice_blocking_input() {
            active_slots.push((5, &self.send_btn_focus));
        }
        let Some(cur) = active_slots.iter().position(|(slot, _)| *slot == cur_slot) else {
            return;
        };
        match resolve_dialog_nav_key(
            event.keystroke.key.as_str(),
            event.keystroke.modifiers,
            event.is_held,
            cur,
            active_slots.len(),
        ) {
            DialogNavStep::Move(next) => {
                active_slots[next].1.focus(window, cx);
                self.footer_kbd_active = true;
                self.footer_last_pointer = Some(window.mouse_position());
                cx.stop_propagation();
                cx.notify();
            }
            DialogNavStep::Activate(idx) => {
                let slot = active_slots[idx].0;
                self.footer_kbd_active = true;
                self.footer_last_pointer = Some(window.mouse_position());
                cx.stop_propagation();
                match slot {
                    0 => self.open_attach_dialog(cx),
                    1 => self.trigger_region_capture(cx),
                    2 if self.is_voice_recording() => {
                        let _ = self.stop_voice_cutoff(window, cx);
                    }
                    2 => self.trigger_voice_button(window, cx),
                    3 => self.toggle_context_popover(provider, window, cx),
                    4 => self.toggle_model_picker(true, window, cx),
                    5 => {
                        if let Some(sid_abort) = abort_session_id {
                            let c = self.client.clone();
                            cx.spawn(async move |weak, cx| {
                                if let Err(e) = c.abort_session(sid_abort).await {
                                    let _ = weak.update(cx, |_, cx| {
                                        cx.emit(ComposerHostEvent::ErrorMessage(e.to_string()));
                                    });
                                }
                            })
                            .detach();
                        } else {
                            self.trigger_submit_from_button(window, cx);
                        }
                    }
                    _ => {}
                }
            }
            DialogNavStep::TabActivated => {
                self.footer_kbd_active = true;
                self.footer_last_pointer = Some(window.mouse_position());
                cx.notify();
            }
            DialogNavStep::Ignore => {}
        }
    }

    /// Atomically deletes the queued item using optimistic-lock `version` and backfills its content
    /// into the bottom main composer ONLY after `200 OK`.
    pub(crate) fn execute_queue_item_backfill(
        &mut self,
        sid: String,
        item: VisibleQueueItem,
        version: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.queue_pending.is_some() || self.draft_key != DraftKey::Session(sid.clone()) {
            return;
        }
        let snap = self.client.snapshot();
        let queue = self.queue_snapshot(
            &sid,
            snap.loaded_sessions
                .get(&sid)
                .and_then(|s| s.queue.as_ref()),
        );
        if queue.version != version {
            cx.emit(ComposerHostEvent::ErrorMessage(
                "排队消息状态已更新，请重新点击编辑。".into(),
            ));
            cx.notify();
            return;
        }
        let mutation = QueueMutation::Delete(item.id.clone());
        self.queue_pending = Some((sid.clone(), mutation.project(queue)));
        let client = self.client.clone();
        let key = DraftKey::Session(sid.clone());
        let (draft_revision, pool) =
            client.with_workspace(|ws| (ws.draft_edit_revision(&key), ws.image_pool().clone()));
        cx.spawn_in(window, async move |weak, cx| {
            let result = async {
                let mut draft = ComposerDraft {
                    cursor_char_offset: item.text.chars().count(),
                    text: item.text,
                    ..ComposerDraft::default()
                };
                if let Some(skill) = item.skill {
                    let cmd = format!("/skill:{skill}");
                    draft.tokens.push(DraftToken::Command {
                        raw: cmd.clone(),
                        name: cmd,
                    });
                }
                for (idx, id) in item.attachment_ids.into_iter().enumerate() {
                    let bytes = client.get_session_attachment_bytes(sid.clone(), id).await?;
                    let env_ctx = item.attachment_env_contexts.get(idx).cloned().flatten();
                    draft.attach_image(pool.admit_image_with_context(bytes, None, env_ctx)?)?;
                }
                let response = mutation.send(client.clone(), sid.clone(), version).await?;
                Ok::<_, ClientError>((response, draft))
            }
            .await;
            let mut result = Some(result);
            let _ = weak.update_in(cx, |this, window, cx| {
                this.queue_pending = None;
                match result.take().expect("queue result consumed once") {
                    Ok((response, mut draft)) => {
                        if let Some(raw) = response.get("queue") {
                            this.queue_receipt =
                                Some((sid.clone(), ParsedQueueSnapshot::from_json(Some(raw))));
                        }
                        let active = this.draft_key == key;
                        let composing = active && this.is_ime_composing(window, cx);
                        let installed = this.client.with_workspace_mut(|ws| {
                            if !active
                                || composing
                                || ws.draft_edit_revision(&key) != draft_revision
                            {
                                return false;
                            }
                            let target = ws.draft_mut(key);
                            target.cursor_char_offset = draft.cursor_char_offset;
                            target.text = std::mem::take(&mut draft.text);
                            target.tokens = std::mem::take(&mut draft.tokens);
                            target.images = std::mem::take(&mut draft.images);
                            true
                        });
                        if !installed {
                            match this.client.retain_recovered_payload(&sid, &draft) {
                                Ok(()) => cx.emit(ComposerHostEvent::TopNotice(
                                    "排队消息已移到本地发件箱，可在原会话重新编辑。".into(),
                                )),
                                Err(err) => {
                                    cx.emit(ComposerHostEvent::ErrorMessage(err.to_string()))
                                }
                            }
                        } else if active {
                            this.cancel_voice_all_inner(cx);
                            this.pull_from_workspace(window, cx);
                            this.focus_handle(cx).focus(window, cx);
                        }
                    }
                    Err(err) => cx.emit(ComposerHostEvent::ErrorMessage(err.to_string())),
                }
                cx.notify();
            });
            if let Some(Ok((_, draft))) = result {
                let _ = client.retain_recovered_payload(&sid, &draft);
            }
        })
        .detach();
        cx.notify();
    }

    fn current_model_choice(
        &self,
        snap: &cst_client::ClientSnapshot,
    ) -> (String, String, String, String) {
        let draft_override = self.client.with_workspace(|ws| {
            ws.draft(&self.draft_key).map(|d| {
                (
                    d.selected_provider.clone(),
                    d.selected_model_id.clone(),
                    d.selected_thinking_level.clone(),
                )
            })
        });
        let empty_models = cst_client::ModelsSnapshot::default();
        let models_ref = snap.models.as_deref().unwrap_or(&empty_models);
        let base_model = if matches!(self.draft_key, DraftKey::NewSession) {
            models_ref
                .default_model
                .as_ref()
                .or(models_ref.selected.as_ref())
                .or_else(|| models_ref.models.first())
        } else {
            models_ref
                .selected
                .as_ref()
                .or(models_ref.default_model.as_ref())
                .or_else(|| models_ref.models.first())
        };

        let provider = draft_override
            .as_ref()
            .and_then(|o| o.0.clone())
            .or_else(|| base_model.map(|m| m.provider.clone()))
            .unwrap_or_else(|| "cstoa".to_owned());
        let model_id = draft_override
            .as_ref()
            .and_then(|o| o.1.clone())
            .or_else(|| base_model.map(|m| m.id.clone()))
            .unwrap_or_else(|| "未选择模型".to_owned());
        let active_model = find_model_choice(models_ref, &provider, &model_id);
        let model_label = active_model
            .map(|m| {
                if m.name.trim().is_empty() {
                    m.id.clone()
                } else {
                    m.name.clone()
                }
            })
            .unwrap_or_else(|| model_id.clone());
        let thinking = draft_override
            .and_then(|o| o.2)
            .or_else(|| active_model.and_then(|m| m.thinking_level.clone()));
        let levels = active_thinking_levels(models_ref, &provider, &model_id);
        let thinking = thinking
            .filter(|level| levels.contains(level))
            .or_else(|| {
                (!levels.is_empty()).then(|| cst_tui::default_thinking_level_for_levels(levels))
            })
            .unwrap_or_else(|| "off".to_owned());

        (provider, model_id, model_label, thinking)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_completion_popover(
        &mut self,
        _mono_family: SharedString,
        palette: &DesktopPalette,
        kbd_style: KeyboardFocusStyleDto,
        transparency_enabled: bool,
        scale_factor: f32,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<gpui_kit::AnyElement> {
        let comp_open = self.completion.is_some();
        if let Some(ref active) = self.completion {
            self.last_completion = Some(active.clone());
        }
        let comp_p = motion::surface_presence(
            "composer-comp-presence",
            comp_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        if !comp_open && comp_p <= 0.001 {
            self.last_completion = None;
            return None;
        }
        let comp = self.completion.as_ref().or(self.last_completion.as_ref())?;
        let interactive = comp_open;
        if interactive {
            self.comp_tracker.clear();
        }
        let kbd_active = interactive && self.comp_kbd_active;
        let ent_move = entity.clone();
        let mut pop = render_frosted_surface(
            if interactive {
                "composer-completion-popover-p2bit"
            } else {
                "composer-completion-popover-p2bit-exit"
            },
            FrostedGlassSpec::popover(palette).with_opacity(comp_p),
            palette.bg_glass,
            transparency_enabled,
            scale_factor,
        )
        .w_full()
        .p(space::INLINE)
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_hairline)
        .flex()
        .flex_col()
        .gap(space::MICRO);
        if interactive {
            pop = pop
                .occlude()
                .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(move |ev: &MouseMoveEvent, _w, cx| {
                    ent_move.update(cx, |this, cx| {
                        if this.comp_kbd_active
                            && pointer_moved_past_threshold(
                                &mut this.comp_last_pointer,
                                ev.position,
                            )
                        {
                            this.comp_kbd_active = false;
                            cx.notify();
                        }
                    });
                });
        }

        let list_max_h = if matches!(self.draft_key, DraftKey::NewSession) {
            px(320.0)
        } else {
            px(360.0)
        };
        let mut active_spec: Option<KbdDynamicSpec> = None;

        match comp {
            CompletionPopupState::Slash {
                items,
                selected_idx,
                ..
            } => {
                if kbd_active && !items.is_empty() {
                    active_spec = Some(KbdDynamicSpec::row(format!(
                        "comp-{}",
                        (*selected_idx).min(items.len() - 1)
                    )));
                }
                pop = pop.child(render_completion_header(
                    "命令与诊断技能",
                    "↑↓ 选择 · Tab 补全 · Esc 关闭",
                    palette,
                ));
                let mut scroll = div()
                    .id(if interactive {
                        "composer-slash-list"
                    } else {
                        "composer-slash-list-exit"
                    })
                    .relative()
                    .max_h(list_max_h)
                    .flex()
                    .flex_col()
                    .gap(space::MICRO);
                scroll = scroll.track_scroll(&self.completion_scroll);
                scroll = if interactive {
                    scroll.overflow_y_scroll()
                } else {
                    scroll.overflow_hidden()
                };
                let mut saw_skill = false;
                let mut inserted_sep = false;
                for (idx, item) in items.iter().enumerate() {
                    let is_skill = item.command.starts_with("/skill:");
                    if is_skill {
                        saw_skill = true;
                    } else if saw_skill && !inserted_sep {
                        inserted_sep = true;
                        scroll = scroll.child(
                            div()
                                .w_full()
                                .py(space::TIGHT)
                                .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
                        );
                    }
                    let is_sel = idx == *selected_idx;
                    let ent = entity.clone();
                    let tr = self.comp_tracker.clone();
                    let row_key = SharedString::from(format!("comp-{idx}"));
                    let item_icon = icon_for_token_key(item.short_label);
                    let slash_id = SharedString::from(format!("slash-item-{}", item.short_label));
                    let slash_label =
                        SharedString::from(format!("{} {}", item.short_label, item.description));
                    let row = apply_scale(div(), scale::UI)
                        .id(if interactive {
                            slash_id.clone()
                        } else {
                            SharedString::from(format!("slash-item-{}-exit", item.short_label))
                        })
                        .h(height::CONTROL)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .bg(if is_sel && !kbd_active {
                            palette.bg_item_active
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(space::COMPONENT)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_shrink_0()
                                .gap(space::INLINE)
                                .child(Icon::new(item_icon).size(icon::MD).text_color(if is_sel {
                                    palette.accent_ink
                                } else {
                                    palette.text_secondary
                                }))
                                .child(
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(item.short_label),
                                ),
                        )
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .flex_1()
                                .min_w_0()
                                .text_color(if is_sel {
                                    palette.text_primary
                                } else {
                                    palette.text_secondary
                                })
                                .truncate()
                                .child(cjk_inline_label(item.description)),
                        );
                    let hover_bg = if is_sel {
                        palette.bg_item_active
                    } else {
                        palette.bg_item_hover
                    };
                    scroll = scroll.child(if interactive {
                        row.test_support()
                            .a11y_listitem(slash_id, slash_label, is_sel)
                            .hover(move |s| if kbd_active { s } else { s.bg(hover_bg) })
                            .on_click(move |_, w, cx| {
                                ent.update(cx, |this, cx| {
                                    if let Some(CompletionPopupState::Slash {
                                        ref mut selected_idx,
                                        ..
                                    }) = this.completion
                                    {
                                        *selected_idx = idx;
                                    }
                                    this.accept_selected_completion(w, cx);
                                });
                            })
                            .on_prepaint(move |bounds, _, _| tr.set(row_key.clone(), bounds))
                            .into_any_element()
                    } else {
                        row.into_any_element()
                    });
                }
                pop = pop.child(div().relative().w_full().child(if interactive {
                    smooth_wheel_scroll(
                        &self.completion_scroll,
                        &self.completion_smooth_scroll,
                        cx.reduce_motion(),
                        scroll,
                    )
                    .into_any_element()
                } else {
                    scroll.into_any_element()
                }));
            }
            CompletionPopupState::Files {
                query,
                paths,
                selected_idx,
                ..
            } => {
                if kbd_active && !paths.is_empty() {
                    active_spec = Some(KbdDynamicSpec::row(format!(
                        "comp-{}",
                        (*selected_idx).min(paths.len() - 1)
                    )));
                }
                let match_label = if query.is_empty() {
                    SharedString::from("工作目录文件 · 匹配 \"@\"")
                } else {
                    SharedString::from(format!("工作目录文件 · 匹配 \"@{query}\""))
                };
                pop = pop.child(render_completion_header(
                    match_label,
                    "↑↓ 选择 · Tab 引用 · Esc 关闭",
                    palette,
                ));
                let mut scroll = div()
                    .id(if interactive {
                        "composer-files-list"
                    } else {
                        "composer-files-list-exit"
                    })
                    .relative()
                    .max_h(list_max_h)
                    .flex()
                    .flex_col()
                    .gap(space::MICRO);
                scroll = scroll.track_scroll(&self.completion_scroll);
                scroll = if interactive {
                    scroll.overflow_y_scroll()
                } else {
                    scroll.overflow_hidden()
                };
                for (idx, path) in paths.iter().enumerate() {
                    let is_sel = idx == *selected_idx;
                    let ent = entity.clone();
                    let tr = self.comp_tracker.clone();
                    let row_key = SharedString::from(format!("comp-{idx}"));
                    let file_id = SharedString::from(format!("file-completion-item-{idx}"));
                    let file_icon = icon_for_workspace_path(path);
                    let (primary_name, parent_dir) = split_workspace_path_display(path);
                    let row = apply_scale(div(), scale::UI)
                        .id(if interactive {
                            file_id.clone()
                        } else {
                            SharedString::from(format!("file-completion-item-{idx}-exit"))
                        })
                        .h(height::CONTROL)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .bg(if is_sel && !kbd_active {
                            palette.bg_item_active
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(space::COMPONENT)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::INLINE)
                                .when(parent_dir.is_some(), |el| el.flex_shrink_0())
                                .when(parent_dir.is_none(), |el| el.flex_1().min_w_0())
                                .child(Icon::new(file_icon).size(icon::MD).text_color(if is_sel {
                                    palette.accent_ink
                                } else {
                                    palette.text_secondary
                                }))
                                .child(
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .text_color(palette.text_primary)
                                        .truncate()
                                        .when(parent_dir.is_some(), |el| {
                                            el.flex_shrink_0().max_w(px(320.0))
                                        })
                                        .when(parent_dir.is_none(), |el| el.flex_1().min_w_0())
                                        .child(SharedString::from(primary_name.to_owned())),
                                ),
                        )
                        .when_some(parent_dir, |row, parent| {
                            row.child(
                                apply_scale(div(), scale::CAPTION)
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(palette.text_secondary)
                                    .truncate()
                                    .child(SharedString::from(parent.to_owned())),
                            )
                        });
                    let hover_bg = if is_sel {
                        palette.bg_item_active
                    } else {
                        palette.bg_item_hover
                    };
                    scroll = scroll.child(if interactive {
                        row.test_support()
                            .a11y_listitem(file_id, path.clone(), is_sel)
                            .hover(move |s| if kbd_active { s } else { s.bg(hover_bg) })
                            .on_click(move |_, w, cx| {
                                ent.update(cx, |this, cx| {
                                    if let Some(CompletionPopupState::Files {
                                        ref mut selected_idx,
                                        ..
                                    }) = this.completion
                                    {
                                        *selected_idx = idx;
                                    }
                                    this.accept_selected_completion(w, cx);
                                });
                            })
                            .on_prepaint(move |bounds, _, _| tr.set(row_key.clone(), bounds))
                            .into_any_element()
                    } else {
                        row.into_any_element()
                    });
                }
                pop = pop.child(div().relative().w_full().child(if interactive {
                    smooth_wheel_scroll(
                        &self.completion_scroll,
                        &self.completion_smooth_scroll,
                        cx.reduce_motion(),
                        scroll,
                    )
                    .into_any_element()
                } else {
                    scroll.into_any_element()
                }));
            }
        }

        if interactive {
            pop = pop.child(render_gliding_dynamic_indicator(
                "composer-comp",
                kbd_style,
                active_spec,
                self.comp_tracker.clone(),
                palette,
                window,
                cx,
            ));
        }

        let animated_pop = motion::apply_popover_motion(pop, comp_p, 6.0, scale_factor, Vec::new());
        let pop_el = if interactive {
            animated_pop.test_support().into_any_element()
        } else {
            animated_pop.into_any_element()
        };

        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_full()
                .pb(space::INLINE)
                .child(pop_el)
                .into_any_element(),
        )
    }
}

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reconcile_external_draft_changes(window, cx);
        if self.completion.is_some() && !self.completion_is_current(cx) {
            self.clear_completion();
        }

        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let transparency_enabled = theme_global.transparency_enabled;
        let scale_factor = window.scale_factor();
        let mono_family = theme_global.mono_font_family;

        let snap = self.client.snapshot();
        let kbd_style = snap.desktop_settings.keyboard_focus_style;
        let active_session = match &self.draft_key {
            DraftKey::Session(sid) => snap.loaded_sessions.get(sid).cloned(),
            DraftKey::NewSession => None,
        };
        let is_session_running = active_session.as_ref().is_some_and(|s| s.running);

        let draft_images = self.client.with_workspace(|ws| {
            ws.draft(&self.draft_key)
                .map(|d| d.images.clone())
                .unwrap_or_default()
        });

        let empty_models = cst_client::ModelsSnapshot::default();
        let models_ref = snap.models.as_deref().unwrap_or(&empty_models);
        let (cur_provider, cur_model_id, cur_model_label, cur_thinking) =
            self.current_model_choice(&snap);
        let scoped_models = resolve_scoped_models(models_ref);
        let (context_usage, usage_stats) = match &self.draft_key {
            DraftKey::Session(_) => (
                active_session
                    .as_ref()
                    .and_then(|s| s.context_usage.as_ref()),
                active_session.as_ref().and_then(|s| s.usage.as_ref()),
            ),
            DraftKey::NewSession => (None, None),
        };
        let percent_opt = context_usage
            .and_then(|u| u.get("percent"))
            .and_then(Value::as_f64);

        let is_focused = self
            .textarea
            .read(cx)
            .presentation()
            .focus_handle()
            .is_focused(window);

        let entity = cx.entity();

        // 1. Optional QueueBar (`m8vsf` / `rnehA`) with smooth height/opacity reveal & row-enter transitions
        let queue_element = if let DraftKey::Session(ref sid) = self.draft_key {
            let raw_server_queue =
                self.queue_snapshot(sid, active_session.as_ref().and_then(|s| s.queue.as_ref()));
            let server_queue = if let Some(sess) = active_session.as_ref() {
                raw_server_queue.without_committed_messages(&sess.messages, &sess.entries)
            } else {
                raw_server_queue
            };
            let parsed_queue = self
                .queue_pending
                .as_ref()
                .filter(|(key, queue)| key == sid && queue.version == server_queue.version)
                .map_or(&server_queue, |(_, projected)| projected);

            let has_live_queue = !parsed_queue.items.is_empty();
            let session_loaded = active_session.is_some();
            let (snap_next, measured_count, measured_h, newly_added_ids, exit_snapshot) =
                self.queue_motion_cache.update(cx, |cache, _| {
                    if !cache.initialized || cache.session_id != *sid {
                        cache.session_id = sid.clone();
                        cache.initialized = session_loaded || has_live_queue;
                        cache.snap_next = true;
                        cache.measured_count = 0;
                        cache.measured_h = 0.0;
                        cache.seen_ids = parsed_queue.items.iter().map(|i| i.id.clone()).collect();
                        cache.last_non_empty = has_live_queue.then(|| parsed_queue.clone());
                        (
                            true,
                            0usize,
                            0.0_f32,
                            BTreeSet::new(),
                            cache.last_non_empty.clone(),
                        )
                    } else {
                        let mut added = BTreeSet::new();
                        if has_live_queue {
                            for item in &parsed_queue.items {
                                if !cache.seen_ids.contains(&item.id) {
                                    added.insert(item.id.clone());
                                }
                            }
                            cache.seen_ids =
                                parsed_queue.items.iter().map(|i| i.id.clone()).collect();
                            cache.last_non_empty = Some(parsed_queue.clone());
                        }
                        (
                            cache.snap_next,
                            cache.measured_count,
                            cache.measured_h,
                            added,
                            cache.last_non_empty.clone(),
                        )
                    }
                });

            let target_queue_h = if has_live_queue {
                if measured_count == parsed_queue.items.len() && measured_h > 1.0 {
                    measured_h
                } else {
                    expected_queue_slot_height(parsed_queue.items.len())
                }
            } else {
                0.0_f32
            };
            let snap_now = snap_next || cx.reduce_motion();
            let queue_h_policy = if snap_now {
                Transition::new(Duration::ZERO)
            } else if has_live_queue {
                Transition::new(motion::RESIZE).ease(motion::ease_out())
            } else {
                Transition::new(Duration::from_millis(220)).ease(motion::ease_out())
            };
            let queue_op_policy = if snap_now {
                Transition::new(Duration::ZERO)
            } else if has_live_queue {
                Transition::new(motion::FLIP_ENTER).ease(motion::ease_out())
            } else {
                Transition::new(motion::SURFACE_CLOSE).ease(motion::ease_out())
            };
            let queue_h_mv = transition_with_status(
                SharedString::from(format!("composer-queue-slot-h-{:?}", entity.entity_id())),
                target_queue_h,
                queue_h_policy,
                window,
                cx,
            );
            let queue_op_mv = transition_with_status(
                SharedString::from(format!("composer-queue-slot-op-{:?}", entity.entity_id())),
                if has_live_queue { 1.0_f32 } else { 0.0_f32 },
                queue_op_policy,
                window,
                cx,
            );
            if snap_next {
                self.queue_motion_cache.update(cx, |s, _| {
                    s.snap_next = false;
                });
            }

            let queue_anim_running = matches!(
                queue_h_mv.status,
                MotionStatus::Running | MotionStatus::Delayed
            ) || matches!(
                queue_op_mv.status,
                MotionStatus::Running | MotionStatus::Delayed
            );
            let anim_queue_h = motion::snap_device_px(queue_h_mv.value.max(0.0), scale_factor);
            let anim_queue_op = queue_op_mv.value.clamp(0.0, 1.0);

            let display_queue_and_exiting: Option<(&ParsedQueueSnapshot, bool)> = if has_live_queue
            {
                Some((parsed_queue, false))
            } else if anim_queue_h > 0.5 || queue_anim_running {
                exit_snapshot.as_ref().map(|snap_q| (snap_q, true))
            } else {
                if exit_snapshot.is_some() {
                    self.queue_motion_cache.update(cx, |s, _| {
                        s.last_non_empty = None;
                        s.seen_ids.clear();
                    });
                }
                None
            };

            display_queue_and_exiting.and_then(|(display_queue, exiting)| {
                let q1 = (entity.clone(), sid.clone());
                let q3 = (entity.clone(), sid.clone());
                let q4 = (entity.clone(), sid.clone());
                let q_edit = (entity.clone(), sid.clone());
                let q_key = (entity.clone(), sid.clone(), display_queue.clone());
                let q_move = entity.clone();
                let queue_focused = !exiting && self.queue_focus.is_focused(window);
                let queue_selected_id = self
                    .queue_selected_id
                    .clone()
                    .filter(|id| display_queue.items.iter().any(|item| &item.id == id))
                    .or_else(|| display_queue.items.first().map(|item| item.id.clone()));
                let bar_el = render_queue_bar(
                    display_queue,
                    sid,
                    &palette,
                    QueueBarKbdProps {
                        kbd_style,
                        kbd_active: queue_focused && self.queue_kbd_active,
                        selected_id: queue_selected_id,
                        action: self.queue_action,
                        tracker: self.queue_tracker.clone(),
                        focus_handle: self.queue_focus.clone(),
                        on_key_down: Rc::new(move |ev, w, cx| {
                            q_key.0.update(cx, |this, cx| {
                                this.handle_queue_key(&q_key.1, &q_key.2, ev, w, cx);
                            });
                        }),
                        on_mouse_move: Rc::new(move |ev, _w, cx| {
                            q_move.update(cx, |this, cx| {
                                if this.queue_kbd_active
                                    && pointer_moved_past_threshold(
                                        &mut this.queue_last_pointer,
                                        ev.position,
                                    )
                                {
                                    this.queue_kbd_active = false;
                                    cx.notify();
                                }
                            });
                        }),
                    },
                    QueueBarMotionProps {
                        exiting,
                        newly_added_ids: &newly_added_ids,
                    },
                    window,
                    cx,
                    QueueBarCallbacks {
                        on_steer: Rc::new(move |id, version, w, cx| {
                            q1.0.update(cx, |this, cx| {
                                this.mutate_queue(
                                    q1.1.clone(),
                                    version,
                                    QueueMutation::Steer(id),
                                    w,
                                    cx,
                                );
                            });
                        }),
                        on_delete: Rc::new(move |id, version, w, cx| {
                            q3.0.update(cx, |this, cx| {
                                this.mutate_queue(
                                    q3.1.clone(),
                                    version,
                                    QueueMutation::Delete(id),
                                    w,
                                    cx,
                                );
                            });
                        }),
                        on_reorder: Rc::new(move |version, ids, w, cx| {
                            q4.0.update(cx, |this, cx| {
                                this.mutate_queue(
                                    q4.1.clone(),
                                    version,
                                    QueueMutation::Reorder(ids),
                                    w,
                                    cx,
                                );
                            });
                        }),
                        on_edit: Rc::new(move |item, version, _w, cx| {
                            let sid_for_edit = q_edit.1.clone();
                            q_edit.0.update(cx, |this, cx| {
                                if this.queue_pending.is_some()
                                    || this.draft_key != DraftKey::Session(sid_for_edit.clone())
                                {
                                    return;
                                }
                                cx.emit(ComposerHostEvent::RequestEditQueueItem {
                                    session_id: sid_for_edit,
                                    item,
                                    version,
                                });
                            });
                        }),
                    },
                )?;

                let queue_cache_prepaint = self.queue_motion_cache.clone();
                let live_item_count = display_queue.items.len();
                let mut inner = div()
                    .w_full()
                    .pb(space::COMPONENT)
                    .flex_shrink_0()
                    .opacity(anim_queue_op)
                    .child(bar_el);
                if !exiting {
                    inner = inner.on_prepaint(move |bounds, window, cx| {
                        let actual_h = f32::from(bounds.size.height);
                        if actual_h <= 1.0 {
                            return;
                        }
                        let mut changed = false;
                        queue_cache_prepaint.update(cx, |s, _| {
                            if s.measured_count != live_item_count
                                || (s.measured_h - actual_h).abs() > 0.5
                            {
                                s.measured_count = live_item_count;
                                s.measured_h = actual_h;
                                if (actual_h - target_queue_h).abs() > 0.5 {
                                    changed = true;
                                }
                            }
                        });
                        if changed {
                            window.request_animation_frame();
                        }
                    });
                }

                Some(
                    div()
                        .w_full()
                        .h(px(anim_queue_h))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .justify_start()
                        .flex_shrink_0()
                        .child(inner),
                )
            })
        } else {
            let _ = transition_with_status(
                SharedString::from(format!("composer-queue-slot-h-{:?}", entity.entity_id())),
                0.0_f32,
                Transition::new(Duration::ZERO),
                window,
                cx,
            );
            let _ = transition_with_status(
                SharedString::from(format!("composer-queue-slot-op-{:?}", entity.entity_id())),
                0.0_f32,
                Transition::new(Duration::ZERO),
                window,
                cx,
            );
            None
        };

        // 2. Optional `88×68px` draft image thumbnails row (`08 > p8p2YG`)
        let thumbs_element = (!draft_images.is_empty()).then(|| {
            let mut row = div()
                .id("composer-draft-thumbs-row")
                .test_support()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(space::COMPONENT);

            for (idx, handle) in draft_images.iter().enumerate() {
                let gpui_img = gpui_image_from_handle(handle);
                let title = SharedString::from(handle.file_name().unwrap_or("草稿附图").to_owned());
                let dims = Some(handle.dimensions());
                let has_env = handle.has_env_context();
                let handle_for_open = handle.clone();
                let ent_open = entity.clone();
                let ent_rm = entity.clone();
                let gpui_img_open = gpui_img.clone();

                let thumb_id = SharedString::from(format!("composer-draft-thumb-{idx}"));
                let thumb_rm_id = SharedString::from(format!("composer-draft-thumb-rm-{idx}"));
                let thumb_label = SharedString::from(format!("预览附图：{title}"));
                let thumb_rm_label = SharedString::from(format!("移除附图：{title}"));

                row = row.child(
                    div()
                        .id(thumb_id.clone())
                        .test_support()
                        .a11y_button(thumb_id, thumb_label)
                        .tab_index(0)
                        .relative()
                        .w(px(88.0))
                        .h(px(68.0))
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(if has_env {
                            palette.accent_ink
                        } else {
                            palette.border_subtle
                        })
                        .bg(palette.bg_surface)
                        .overflow_hidden()
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            let prior = w.focused(cx);
                            let target = LightboxImageTarget {
                                title: title.clone(),
                                dimensions: dims,
                                image: gpui_img_open.clone(),
                                prior_focus: prior,
                                env_context: handle_for_open.env_context(),
                                draft_image_handle: Some(handle_for_open.clone()),
                                readonly_queue: None,
                            };
                            ent_open.update(cx, |_, cx| {
                                cx.emit(ComposerHostEvent::OpenLightbox(target));
                            });
                        })
                        .child(
                            img(ImageSource::Image(gpui_img))
                                .size_full()
                                .rounded(radius::CONTROL)
                                .object_fit(ObjectFit::Cover),
                        )
                        .children(has_env.then(|| render_env_corner_badge(&palette)))
                        .child(
                            div()
                                .id(thumb_rm_id.clone())
                                .test_support()
                                .a11y_button(thumb_rm_id, thumb_rm_label)
                                .tab_index(0)
                                .absolute()
                                .top(space::TIGHT)
                                .right(space::TIGHT)
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(radius::FULL)
                                .bg(palette.bg_elevated)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(palette.bg_surface))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    ent_rm.update(cx, |this, cx| {
                                        this.remove_draft_image(idx, cx);
                                    });
                                })
                                .child(
                                    Icon::new(IconName::X)
                                        .size(px(12.0))
                                        .text_color(palette.text_primary),
                                ),
                        ),
                );
            }
            row
        });

        // 3. `Textarea` with `28px` `InlineToken` (`MkfFr`) renderer & clipboard image paste hook
        let has_inline_tokens = !self.textarea.read(cx).content().tokens().is_empty();
        let make_textarea = |state: &Entity<TextareaState>| {
            let ent_paste = entity.clone();
            Textarea::new(state)
                .xsmall()
                .appearance(false)
                .bordered(false)
                .text_size(scale::BODY.font_size)
                // `gpui-base` clips custom inline tokens to `line_height`; raise to `32px` while tokens are
                // present so the `28px` `MkfFr` chip keeps crisp top/bottom borders, corners, and shadow.
                .line_height(if has_inline_tokens {
                    px(32.0)
                } else {
                    scale::BODY.line_height
                })
                .token(move |tok_ctx, _window, _cx| {
                    let tok = tok_ctx.token();
                    let label = tok.label().clone();
                    let has_non_ascii = !label.is_ascii();
                    let token_icon = icon_for_token_key(tok.id().as_ref());
                    let chip_shadow = vec![
                        gpui::BoxShadow {
                            color: palette.highlight_top,
                            offset: gpui::point(px(0.0), px(1.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(0.0),
                            inset: true,
                        },
                        gpui::BoxShadow {
                            color: palette.shadow_panel_sm,
                            offset: gpui::point(px(0.0), px(1.0)),
                            blur_radius: px(2.0),
                            spread_radius: px(0.0),
                            inset: false,
                        },
                    ];

                    div()
                        .h(height::COMPACT)
                        .pl(space::TIGHT)
                        .pr(space::INLINE)
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_hairline)
                        .bg(palette.bg_special)
                        .shadow(chip_shadow)
                        .flex()
                        .items_center()
                        .gap(space::DETAIL)
                        .child(
                            div()
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(radius::CONTROL)
                                // `$accent-tint` (`#EEF2FF` light / `#1D284B` dark)
                                .bg(palette.accent_subtle)
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(
                                    Icon::new(token_icon)
                                        .size(px(14.0))
                                        .text_color(palette.accent_ink),
                                ),
                        )
                        .child(if has_non_ascii {
                            apply_scale(div(), scale::UI_MEDIUM)
                                .text_color(palette.text_primary)
                                .child(cjk_inline_label(label))
                                .into_any_element()
                        } else {
                            apply_scale(div(), scale::UI_MEDIUM)
                                .text_color(palette.text_primary)
                                .child(label)
                                .into_any_element()
                        })
                })
                .on_paste(move |clip: &ClipboardItem, _window, cx| {
                    let mut consumed = false;
                    let mut pasted_images: Vec<(Vec<u8>, String)> = Vec::new();
                    let mut pasted_paths: Vec<PathBuf> = Vec::new();
                    for entry in clip.entries() {
                        match entry {
                            ClipboardEntry::Image(img) => {
                                let name = crate::clipboard_image_default_name(img.format());
                                pasted_images.push((img.bytes().to_vec(), name));
                                consumed = true;
                            }
                            ClipboardEntry::ExternalPaths(ext) => {
                                let img_paths: Vec<PathBuf> = ext
                                    .paths()
                                    .iter()
                                    .filter(|p| {
                                        p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                                            matches!(
                                                ext.to_ascii_lowercase().as_str(),
                                                "png" | "jpg" | "jpeg" | "gif" | "webp"
                                            )
                                        })
                                    })
                                    .cloned()
                                    .collect();
                                if !img_paths.is_empty() {
                                    pasted_paths.extend(img_paths);
                                    consumed = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    if consumed {
                        ent_paste.update(cx, |this, cx| {
                            for (bytes, name) in pasted_images {
                                this.attach_image_bytes(bytes, Some(name), cx);
                            }
                            if !pasted_paths.is_empty() {
                                this.attach_image_paths(pasted_paths, cx);
                            }
                        });
                    }
                    consumed
                })
        };
        let textarea_element = make_textarea(&self.textarea)
            .readonly(self.is_voice_blocking_input())
            .accessibility_id("composer-input")
            .aria_label("对话输入框");
        let preview = self
            .voice_live_span
            .as_ref()
            .map(|span| span.preview.clone());

        // 4. Bottom `28px` action bar (`QG05v`), with compact `24×24` + `2px` gap left buttons
        self.footer_tracker.clear();
        let tr_attach = self.footer_tracker.clone();
        let tr_capture = self.footer_tracker.clone();
        let tr_voice = self.footer_tracker.clone();
        let tr_cancel = self.footer_tracker.clone();
        let tr_ctx = self.footer_tracker.clone();
        let tr_model = self.footer_tracker.clone();
        let tr_send = self.footer_tracker.clone();
        let ent_attach = entity.clone();
        let (attach_pressed, attach_press) =
            motion::icon_press_state("composer-attach-btn", window, cx);
        let attach_btn = div()
            .id("composer-attach-btn")
            .test_support()
            .a11y_button("composer-attach-btn", "添加图片附件")
            .desktop_tooltip("composer-attach-btn", "添加图片附件")
            .track_focus(&self.attach_btn_focus)
            .tab_index(0)
            .w(height::INLINE)
            .h(height::INLINE)
            .rounded(radius::CONTROL)
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(palette.bg_item_hover))
            .on_icon_press(attach_press)
            .on_click(move |_, _, cx| {
                ent_attach.update(cx, |this, cx| this.open_attach_dialog(cx));
            })
            .on_prepaint(move |bounds, _, _| tr_attach.set("footer-0", bounds))
            .child(motion::animated_icon_press(
                "composer-attach-btn",
                attach_pressed,
                Icon::new(IconName::Plus)
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
                window,
                cx,
            ));

        let session_scope = match &self.draft_key {
            DraftKey::Session(sid) => sid.as_str(),
            DraftKey::NewSession => "new",
        };
        let ent_ctx_btn = entity.clone();
        let prov_for_ctx = cur_provider.clone();
        let context_ring = div()
            .on_prepaint(move |bounds, _, _| tr_ctx.set("footer-3", bounds))
            .child(render_context_ring_button(
                session_scope,
                percent_opt,
                self.context_popover_open,
                &self.context_btn_focus,
                &palette,
                window,
                cx,
                move |w, cx| {
                    let p = prov_for_ctx.clone();
                    ent_ctx_btn.update(cx, |this, cx| {
                        this.toggle_context_popover(p, w, cx);
                    });
                },
            ));

        let is_recording = self.is_voice_recording();
        let eff_composer_w = {
            let measured = self.composer_card_width.get();
            if measured > 0.0 {
                measured
            } else {
                f32::from(window.viewport_size().width)
            }
        };
        let show_thinking = eff_composer_w > 460.0;
        let thinking_label = thinking_level_label(&cur_thinking);
        let thinking_dur = if cx.reduce_motion() {
            Duration::ZERO
        } else {
            motion::FLIP_ENTER
        };
        let thinking_p = gpui_kit::base::motion::transition(
            SharedString::from(format!("composer-thinking-vis-{session_scope}")),
            if show_thinking { 1.0_f32 } else { 0.0_f32 },
            Transition::new(thinking_dur).ease(motion::ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);

        #[derive(Clone, Default)]
        struct ThinkingWidthCache {
            label_and_width: Rc<std::cell::RefCell<(String, f32)>>,
        }
        let thinking_measure = window.use_keyed_state(
            SharedString::from(format!("composer-thinking-width-{session_scope}")),
            cx,
            |_, _| ThinkingWidthCache::default(),
        );
        let thinking_measure_cell = thinking_measure.read(cx).label_and_width.clone();
        let target_thinking_w = {
            let borrowed = thinking_measure_cell.borrow();
            if borrowed.0 == thinking_label && borrowed.1 > 0.0 {
                borrowed.1
            } else {
                let mut est = 0.0_f32;
                for ch in thinking_label.chars() {
                    est += if ch.is_ascii() { 7.5 } else { 12.5 };
                }
                est.max(16.0)
            }
        };
        let composer_scale_factor = window.scale_factor();
        let thinking_slot = (show_thinking || thinking_p > 0.001).then(|| {
            let anim_w =
                motion::snap_device_px(target_thinking_w * thinking_p, composer_scale_factor);
            let anim_gap =
                motion::snap_device_px(f32::from(space::TIGHT) * thinking_p, composer_scale_factor);
            let shift_x = motion::snap_device_px(-4.0 * (1.0 - thinking_p), composer_scale_factor);
            let measure_capture = thinking_measure_cell.clone();
            let measured_text = thinking_label.to_owned();
            div()
                .id("composer-model-thinking-label")
                .ml(px(anim_gap))
                .w(px(anim_w))
                .overflow_hidden()
                .opacity(thinking_p)
                .flex()
                .items_center()
                .child(
                    div()
                        .relative()
                        .left(px(shift_x))
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(palette.text_secondary)
                        .on_children_prepainted(move |bounds, window, _| {
                            if let Some(child_bounds) = bounds.first() {
                                let w = f32::from(child_bounds.size.width).ceil();
                                let mut cell = measure_capture.borrow_mut();
                                if cell.0 != measured_text || (cell.1 - w).abs() > 0.5 {
                                    cell.0.clone_from(&measured_text);
                                    cell.1 = w;
                                    window.request_animation_frame();
                                }
                            }
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .child(cjk_inline_label(thinking_label)),
                        ),
                )
        });

        let ent_picker_btn = entity.clone();
        let picker_open_btn = self.picker_open;
        let model_hover_bg = if picker_open_btn {
            palette.bg_surface
        } else {
            palette.bg_item_hover
        };
        let model_btn = apply_scale(div(), scale::CAPTION)
            .id("composer-model-picker-btn")
            .test_support()
            .a11y_toggle_button(
                "composer-model-picker-btn",
                format!("模型与思考强度：{} {}", cur_model_label, thinking_label),
                picker_open_btn,
            )
            .track_focus(&self.model_btn_focus)
            .tab_index(0)
            .h(height::COMPACT)
            .px(space::DETAIL)
            .rounded(radius::CONTROL)
            .bg(if picker_open_btn {
                palette.bg_surface
            } else {
                gpui_kit::transparent_black()
            })
            .border_1()
            .border_color(if picker_open_btn {
                palette.border_subtle
            } else {
                gpui_kit::transparent_black()
            })
            .flex()
            .items_center()
            .hover(move |s| s.bg(model_hover_bg))
            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(move |_, w, cx| {
                ent_picker_btn.update(cx, |this, cx| {
                    this.toggle_model_picker(false, w, cx);
                });
            })
            .on_prepaint(move |bounds, _, _| tr_model.set("footer-4", bounds))
            .child(
                div()
                    .max_w(px(148.0))
                    .truncate()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label(cur_model_label.clone())),
            )
            .children(thinking_slot)
            .child(
                div()
                    .ml(space::TIGHT)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(motion::animated_chevron(
                        format!(
                            "composer-model-{}",
                            match &self.draft_key {
                                DraftKey::NewSession => "home",
                                DraftKey::Session(s) => s.as_str(),
                            }
                        ),
                        self.picker_open,
                        true,
                        px(12.0),
                        palette.text_secondary,
                        window,
                        cx,
                    )),
            );

        // Unified `28×28px` primary button (`composer-send-btn-b0mrik`, `OQrq0`):
        // when session is running AND draft has neither text/tokens nor attached images, displays `12px` white `Square` to abort;
        // otherwise displays `14px` white `ArrowUp` to send/enqueue.
        let ta_content = self.textarea.read(cx).content();
        let has_draft_content = !ta_content.text().trim().is_empty()
            || !ta_content.tokens().is_empty()
            || !draft_images.is_empty();
        let abort_session_id = match (&self.draft_key, is_session_running && !has_draft_content) {
            (DraftKey::Session(sid), true) => Some(sid.clone()),
            _ => None,
        };
        let abort_session_id_for_key = abort_session_id.clone();
        let is_abort_mode = abort_session_id.is_some();

        let is_voice_blocking = self.is_voice_blocking_input();
        let ent_send = entity.clone();
        let (send_pressed, send_press) =
            motion::icon_press_state("composer-send-btn-b0mrik", window, cx);
        let send_press_t =
            motion::animated_press_progress("composer-send-btn-b0mrik", send_pressed, window, cx);
        let send_disabled = is_voice_blocking || (!is_abort_mode && !has_draft_content);
        let send_bg = if is_voice_blocking {
            palette.bg_surface
        } else if send_disabled {
            palette.accent_solid
        } else {
            motion::lerp_hsla(palette.accent_solid, palette.accent_hover, send_press_t)
        };
        let send_icon_color = if is_voice_blocking {
            palette.text_muted
        } else {
            palette.text_on_accent
        };
        let send_label = if is_voice_blocking {
            "语音输入进行中"
        } else if is_abort_mode {
            "停止生成"
        } else {
            "发送消息"
        };
        let send_btn = div()
            .id("composer-send-btn-b0mrik")
            .test_support()
            .a11y_button("composer-send-btn-b0mrik", send_label)
            .desktop_tooltip("composer-send-btn-b0mrik", send_label)
            .when(!is_voice_blocking, |el| {
                el.track_focus(&self.send_btn_focus).tab_index(0)
            })
            .w(height::COMPACT)
            .h(height::COMPACT)
            .rounded(radius::CONTROL)
            .bg(send_bg)
            .when(is_voice_blocking, |el| {
                el.border_1().border_color(palette.border_subtle)
            })
            .flex()
            .items_center()
            .justify_center()
            .when(send_disabled && !is_voice_blocking, |el| {
                el.opacity(0.42).cursor_default()
            })
            .when(is_voice_blocking, |el| el.cursor_default())
            .when(!send_disabled, |el| {
                el.hover(|s| s.bg(palette.accent_hover))
                    .on_icon_press(send_press)
            })
            .on_click(move |_, w, cx| {
                if is_voice_blocking {
                    return;
                }
                if let Some(ref sid_abort) = abort_session_id {
                    let s = sid_abort.clone();
                    ent_send.update(cx, |this, cx| {
                        let c = this.client.clone();
                        cx.spawn(async move |weak, cx| {
                            if let Err(e) = c.abort_session(s).await {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(ComposerHostEvent::ErrorMessage(e.to_string()));
                                });
                            }
                        })
                        .detach();
                    });
                } else {
                    ent_send.update(cx, |this, cx| this.trigger_submit_from_button(w, cx));
                }
            })
            .on_prepaint(move |bounds, _, _| tr_send.set("footer-5", bounds))
            .child(motion::animated_icon_swap(
                "composer-send-mode",
                is_abort_mode && !is_voice_blocking,
                IconName::ArrowUp,
                IconName::Square,
                px(if is_abort_mode && !is_voice_blocking {
                    12.0
                } else {
                    14.0
                }),
                send_icon_color,
                send_icon_color,
                window,
                cx,
            ));

        let ctx_open = self.context_popover_open;
        let ctx_progress = self
            .context_presence
            .sample(
                if ctx_open { 1.0_f32 } else { 0.0 },
                Transition::new(if ctx_open {
                    motion::POPOVER_OPEN
                } else {
                    motion::SURFACE_CLOSE
                })
                .ease(motion::ease_out()),
                window,
                cx,
            )
            .value
            .clamp(0.0, 1.0);
        let ctx_popover_opt = (ctx_open || ctx_progress > 0.001).then(|| {
            let ent_insights = entity.clone();
            let insights_sid = match &self.draft_key {
                DraftKey::Session(sid) if !sid.is_empty() => Some(sid.clone()),
                _ => None,
            };
            let ctx_metric_scope = format!("{session_scope}:{}", self.context_popover_open_epoch);
            gpui::deferred(
                div()
                    .absolute()
                    .right(px(36.0))
                    .bottom_full()
                    .pb(space::INLINE)
                    .child(render_context_quota_popover(
                        ctx_open,
                        &ctx_metric_scope,
                        ctx_progress,
                        context_usage,
                        usage_stats,
                        mono_family.clone(),
                        &palette,
                        transparency_enabled,
                        scale_factor,
                        &self.context_insights_btn_focus,
                        Rc::new(move |_, cx| {
                            let sid = insights_sid.clone();
                            ent_insights.update(cx, |this, cx| {
                                this.context_popover_open = false;
                                this.context_prior_focus = None;
                                cx.emit(ComposerHostEvent::OpenSessionInsights(sid));
                                cx.notify();
                            });
                        }),
                        window,
                        cx,
                    )),
            )
            .with_priority(20)
        });

        let picker_open = self.picker_open;
        let picker_progress = self
            .picker_presence
            .sample(
                if picker_open { 1.0_f32 } else { 0.0 },
                Transition::new(if picker_open {
                    motion::POPOVER_OPEN
                } else {
                    motion::SURFACE_CLOSE
                })
                .ease(motion::ease_out()),
                window,
                cx,
            )
            .value
            .clamp(0.0, 1.0);
        let picker_popover_opt = (picker_open || picker_progress > 0.001).then(|| {
            let ent_page = entity.clone();
            let ent_sel_m = entity.clone();
            let ent_sel_t = entity.clone();
            let ent_move_p = entity.clone();
            let levels = active_thinking_levels(models_ref, &cur_provider, &cur_model_id);
            gpui::deferred(
                div()
                    .absolute()
                    .right_0()
                    .bottom_full()
                    .pb(space::INLINE)
                    .flex()
                    .flex_col()
                    .items_end()
                    .justify_end()
                    .child(render_model_picker_popover(
                        picker_open,
                        picker_progress,
                        self.picker_open_epoch,
                        self.picker_page,
                        self.picker_hi_idx,
                        kbd_style,
                        self.picker_kbd_active,
                        self.picker_tracker.clone(),
                        &self.picker_scroll,
                        &self.picker_smooth_scroll,
                        &self.thinking_scroll,
                        &self.thinking_smooth_scroll,
                        &scoped_models,
                        &cur_provider,
                        &cur_model_id,
                        &cur_model_label,
                        levels,
                        &cur_thinking,
                        &palette,
                        transparency_enabled,
                        scale_factor,
                        Rc::new(move |next_page, _, cx| {
                            ent_page.update(cx, |this, cx| {
                                this.set_picker_page(next_page);
                                cx.notify();
                            });
                        }),
                        Rc::new(move |provider, model_id, _, cx| {
                            ent_sel_m
                                .update(cx, |this, cx| this.select_model(provider, model_id, cx));
                        }),
                        Rc::new(move |level, w, cx| {
                            ent_sel_t.update(cx, |this, cx| this.select_thinking(level, w, cx));
                        }),
                        Rc::new(move |ev, _w, cx| {
                            ent_move_p.update(cx, |this, cx| {
                                if this.picker_kbd_active
                                    && pointer_moved_past_threshold(
                                        &mut this.picker_last_pointer,
                                        ev.position,
                                    )
                                {
                                    this.picker_kbd_active = false;
                                    cx.notify();
                                }
                            });
                        }),
                        window,
                        cx,
                    )),
            )
            .with_priority(20)
        });

        let narrow_recording = is_recording && eff_composer_w < 520.0;

        let right_cluster = div()
            .relative()
            .flex()
            .items_center()
            .gap(space::INLINE)
            .when(!narrow_recording, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::TIGHT)
                        .child(context_ring)
                        .child(
                            div()
                                .relative()
                                .child(model_btn)
                                .children(picker_popover_opt),
                        ),
                )
            })
            .child(send_btn)
            .children(ctx_popover_opt);

        let footer_slot =
            (!self.picker_open && !self.context_popover_open && self.footer_kbd_active)
                .then(|| self.footer_focused_slot(window))
                .flatten();
        let footer_spec = footer_slot.map(|slot| {
            let tone = if slot == 5 {
                KbdTone::Accent
            } else {
                KbdTone::Neutral
            };
            KbdDynamicSpec::control(format!("footer-{slot}"), KbdRailPlacement::BottomCenter)
                .with_tone(tone)
        });
        let footer_prov = cur_provider.clone();
        let ent_capture = entity.clone();
        let capture_btn = div()
            .id("composer-capture-btn")
            .test_support()
            .a11y_button("composer-capture-btn", "框选截图")
            .desktop_tooltip("composer-capture-btn", "框选截图")
            .track_focus(&self.capture_btn_focus)
            .tab_index(0)
            .w(height::INLINE)
            .h(height::INLINE)
            .rounded(radius::CONTROL)
            .flex()
            .items_center()
            .justify_center()
            .when(!self.footer_kbd_active, |el| {
                el.hover(|s| s.bg(palette.bg_item_hover))
            })
            .on_click(move |_, _window, cx| {
                ent_capture.update(cx, |this, cx| {
                    this.footer_kbd_active = false;
                    this.trigger_region_capture(cx);
                });
            })
            .on_prepaint(move |bounds, _, _| tr_capture.set("footer-1", bounds))
            .child(
                Icon::new(IconName::Scissors)
                    .size(px(16.0))
                    .text_color(palette.text_secondary)
                    .rotate(gpui::percentage(0.25)),
            );

        let is_flushing = self.is_voice_flushing();
        let is_polishing = self.is_voice_polishing();
        let show_mic_loader = is_flushing || is_polishing;
        let animate_voice = composer_motion_allowed(window, cx);
        let voice_rail_t = self
            .voice_rail_presence
            .sample(
                if is_recording { 1.0_f32 } else { 0.0 },
                Transition::new(if !animate_voice {
                    Duration::ZERO
                } else if is_recording {
                    Duration::from_millis(180)
                } else {
                    Duration::from_millis(140)
                })
                .ease(motion::ease_out()),
                window,
                cx,
            )
            .value
            .clamp(0.0, 1.0);
        let mic_loader_raw = self
            .voice_mic_loader_presence
            .sample(
                if show_mic_loader { 1.0_f32 } else { 0.0 },
                if !animate_voice {
                    Transition::new(Duration::ZERO)
                } else if show_mic_loader {
                    Transition::new(Duration::from_millis(220)).ease(motion::ease_spring())
                } else {
                    Transition::new(Duration::from_millis(150)).ease(motion::ease_out())
                },
                window,
                cx,
            )
            .value;
        let mic_loader_op = mic_loader_raw.clamp(0.0, 1.0);
        let voice_hotkey_label = format_voice_hotkey_label(&self.voice_settings.hotkey);
        let voice_tooltip = if is_polishing {
            "正在整理文本".to_owned()
        } else if is_flushing {
            "正在识别".to_owned()
        } else {
            format!("语音输入（{voice_hotkey_label}）")
        };
        let voice_btn_icon: gpui::AnyElement = if mic_loader_op <= 0.005 {
            Icon::new(IconName::Mic)
                .size(px(16.0))
                .text_color(palette.text_secondary)
                .into_any_element()
        } else if mic_loader_op >= 0.995 && (mic_loader_raw - 1.0).abs() < 0.005 {
            motion::animated_accent_ring_spinner(
                "composer-voice-mic-loader",
                px(14.0),
                palette.border_strong,
                palette.accent_solid,
                1.0,
                0.0,
                1.0,
                animate_voice,
                window,
                cx,
            )
        } else {
            let mic_s = (0.68 + 0.32 * (1.0 - mic_loader_op)).clamp(0.68, 1.0);
            let loader_s = (0.68 + 0.32 * mic_loader_raw).clamp(0.68, 1.12);
            let loader_angle = -28.0_f32.to_radians() * (1.0 - mic_loader_raw);
            div()
                .relative()
                .size(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(1.0 - mic_loader_op)
                        .child(
                            Icon::new(IconName::Mic)
                                .size(px(16.0))
                                .text_color(palette.text_secondary)
                                .transform(Transformation::scale(size(mic_s, mic_s))),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(motion::animated_accent_ring_spinner(
                            "composer-voice-mic-loader",
                            px(14.0),
                            palette.border_strong,
                            palette.accent_solid,
                            loader_s,
                            loader_angle,
                            mic_loader_op,
                            animate_voice,
                            window,
                            cx,
                        )),
                )
                .into_any_element()
        };
        let ent_voice = entity.clone();
        let voice_btn = div()
            .id("composer-voice-btn")
            .test_support()
            .a11y_button("composer-voice-btn", voice_tooltip.clone())
            .desktop_tooltip("composer-voice-btn", voice_tooltip)
            .track_focus(&self.voice_btn_focus)
            .tab_index(0)
            .w(height::INLINE)
            .h(height::INLINE)
            .rounded(radius::CONTROL)
            .flex()
            .items_center()
            .justify_center()
            .when(!self.footer_kbd_active, |el| {
                el.hover(|s| s.bg(palette.bg_item_hover))
            })
            .on_click(move |_, w, cx| {
                ent_voice.update(cx, |this, cx| {
                    this.footer_kbd_active = false;
                    this.trigger_voice_button(w, cx);
                });
            })
            .on_prepaint(move |bounds, _, _| tr_voice.set("footer-2", bounds))
            .child(voice_btn_icon);

        // Staggered 3-button exit/enter (`voiceRailSwap`: idx 2 -> 1 -> 0 out, 0 -> 1 -> 2 back).
        let tool_p = |offset: f32| -> f32 { ((voice_rail_t - offset) / 0.72).clamp(0.0, 1.0) };
        let p0 = tool_p(0.16);
        let p1 = tool_p(0.09);
        let p2 = tool_p(0.0);
        let show_tools = !is_recording || voice_rail_t < 0.995;
        let show_rail = is_recording || voice_rail_t > 0.005;

        let mut left_morph = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(height::COMPACT)
            .flex()
            .items_center();

        if show_tools {
            // Outgoing tools are visual only. Only the cancel button owns slot 2.
            let outgoing = |icon: Icon| {
                div()
                    .size(height::INLINE)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon.size(px(16.0)).text_color(palette.text_secondary))
                    .into_any_element()
            };
            let attach_btn = if is_recording {
                outgoing(Icon::new(IconName::Plus))
            } else {
                attach_btn.into_any_element()
            };
            let capture_btn = if is_recording {
                outgoing(Icon::new(IconName::Scissors).rotate(gpui::percentage(0.25)))
            } else {
                capture_btn.into_any_element()
            };
            let voice_btn = if is_recording {
                outgoing(Icon::new(IconName::Mic))
            } else {
                voice_btn.into_any_element()
            };
            let voice_status_opt = (!is_recording
                && (is_polishing || is_flushing)
                && eff_composer_w >= 420.0)
                .then(|| {
                    apply_scale(div(), scale::CAPTION)
                        .id("composer-voice-status-text")
                        .test_support()
                        .pl(space::INLINE)
                        .text_color(palette.text_secondary)
                        .whitespace_nowrap()
                        .child(cjk_inline_label(if is_polishing {
                            "正在整理文本…"
                        } else {
                            "正在识别…"
                        }))
                });
            left_morph = left_morph.child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::MICRO)
                    .child(
                        div()
                            .relative()
                            .left(px(motion::snap_device_px(-2.0 * p0, scale_factor)))
                            .opacity((1.0 - p0).clamp(0.0, 1.0))
                            .child(attach_btn),
                    )
                    .child(
                        div()
                            .relative()
                            .left(px(motion::snap_device_px(-6.0 * p1, scale_factor)))
                            .opacity((1.0 - p1).clamp(0.0, 1.0))
                            .child(capture_btn),
                    )
                    .child(
                        div()
                            .relative()
                            .left(px(motion::snap_device_px(-10.0 * p2, scale_factor)))
                            .opacity((1.0 - p2).clamp(0.0, 1.0))
                            .child(voice_btn),
                    )
                    .children(voice_status_opt),
            );
        }

        if show_rail {
            let (elapsed_secs, bars_slice, pulse_elapsed_s) = match self.voice_recording.as_deref()
            {
                Some(rec) => {
                    let pulse_s = rec.handle.as_ref().map_or_else(
                        || rec.started_at.elapsed().as_secs_f32(),
                        |h| h.elapsed().as_secs_f32(),
                    );
                    (rec.elapsed_secs, rec.bars, pulse_s)
                }
                None => (self.voice_rail_last_secs, self.voice_rail_last_bars, 0.0),
            };
            let mins = elapsed_secs / 60;
            let secs = elapsed_secs % 60;
            let time_str = format!("{mins:02}:{secs:02}");
            let (halo_size, halo_alpha) = if is_recording && animate_voice {
                let phase = (pulse_elapsed_s * std::f32::consts::TAU / 1.8).sin() * 0.5 + 0.5;
                (14.0 + 3.92 * phase, 0.18 - 0.10 * phase)
            } else {
                (14.0, 0.18)
            };
            let compact_wave = eff_composer_w < 520.0;
            let visible_bars = if compact_wave {
                &bars_slice[VOICE_WAVE_BAR_COUNT - 10..]
            } else {
                &bars_slice[..]
            };
            let full_wave_w = (visible_bars.len() as f32) * 5.0 - 3.0;
            let wave_reveal = ((voice_rail_t - 0.15) / 0.85).clamp(0.0, 1.0);
            let wave_clip_w = (full_wave_w * wave_reveal).max(0.0);
            let mid_bar_color = palette.accent_ink.opacity(0.56);
            let mut wave = div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .h(px(20.0))
                .flex_shrink_0();
            for &b in visible_bars {
                let h = (3.0 + b.clamp(0.0, 1.0) * 15.0).round();
                let bar_color = if h <= 4.0 {
                    palette.border_strong
                } else if h <= 9.0 {
                    mid_bar_color
                } else {
                    palette.accent_ink
                };
                wave = wave.child(
                    div()
                        .w(px(2.0))
                        .h(px(h))
                        .rounded(radius::FULL)
                        .bg(bar_color),
                );
            }
            let rail_dx = motion::snap_device_px(-6.0 * (1.0 - voice_rail_t), scale_factor);
            let close_t = ((voice_rail_t - 0.25) / 0.75).clamp(0.0, 1.0);
            let close_dx = motion::snap_device_px(-4.0 * (1.0 - close_t), scale_factor);
            let ent_cancel = entity.clone();
            let mut recording_rail = div()
                .id("composer-voice-recording-rail")
                .absolute()
                .left(px(rail_dx))
                .top_0()
                .h(height::COMPACT)
                .max_w_full()
                .flex()
                .items_center()
                .gap(if compact_wave {
                    space::INLINE
                } else {
                    space::COMPONENT
                })
                .opacity(voice_rail_t.clamp(0.01, 1.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .flex_shrink_0()
                        .child(
                            div()
                                .relative()
                                .w(px(14.0))
                                .h(px(14.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .w(px(halo_size))
                                        .h(px(halo_size))
                                        .rounded(radius::FULL)
                                        .bg(palette.accent_solid.opacity(halo_alpha))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(radius::FULL)
                                                .bg(palette.accent_solid),
                                        ),
                                ),
                        )
                        .child(
                            apply_scale(div(), scale::CAPTION_MEDIUM)
                                .min_w(px(34.0))
                                .flex_shrink_0()
                                .font_features(motion::tabular_nums_features())
                                .text_color(palette.text_primary)
                                .child(SharedString::from(time_str)),
                        ),
                )
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(12.0))
                        .flex_shrink_0()
                        .bg(palette.border_subtle),
                )
                .child(
                    div()
                        .w(px(wave_clip_w))
                        .min_w_0()
                        .h(px(20.0))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .child(wave),
                )
                .child({
                    let cancel_el = div()
                        .id("composer-voice-cancel-btn")
                        .test_support()
                        .when(is_recording, |el| {
                            el.a11y_button("composer-voice-cancel-btn", "停止并保留文本")
                                .desktop_tooltip(
                                    "composer-voice-cancel-btn",
                                    "停止并保留文本（Esc）",
                                )
                                .track_focus(&self.voice_btn_focus)
                                .tab_index(0)
                                .on_prepaint(move |bounds, _, _| tr_cancel.set("footer-2", bounds))
                        })
                        .relative()
                        .left(px(close_dx))
                        .opacity(close_t.clamp(0.0, 1.0))
                        .w(height::INLINE)
                        .h(height::INLINE)
                        .flex_shrink_0()
                        .rounded(radius::CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(9.0))
                                .h(px(9.0))
                                .rounded(px(2.0))
                                .bg(palette.text_secondary),
                        );
                    if is_recording {
                        cancel_el.hover(|s| s.bg(palette.bg_item_hover)).on_click(
                            move |_, w, cx| {
                                ent_cancel.update(cx, |this, cx| {
                                    let _ = this.stop_voice_cutoff(w, cx);
                                });
                            },
                        )
                    } else {
                        cancel_el
                    }
                });
            if is_recording && animate_voice {
                recording_rail = recording_rail.child(
                    gpui::canvas(
                        |bounds, window, _| {
                            if bounds.intersects(&window.content_mask().bounds) {
                                window.request_animation_frame();
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                );
            }
            left_morph = left_morph.child(recording_rail);
        }

        let left_cluster: gpui::AnyElement = left_morph.into_any_element();

        let action_bar = div()
            .relative()
            .h(height::COMPACT)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                this.handle_footer_key(
                    footer_prov.clone(),
                    abort_session_id_for_key.clone(),
                    ev,
                    w,
                    cx,
                );
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if this.footer_kbd_active
                    && pointer_moved_past_threshold(&mut this.footer_last_pointer, ev.position)
                {
                    this.footer_kbd_active = false;
                    cx.notify();
                }
            }))
            .child(left_cluster)
            .child(right_cluster)
            .child(render_gliding_dynamic_indicator(
                "composer-footer",
                kbd_style,
                footer_spec,
                self.footer_tracker.clone(),
                &palette,
                window,
                cx,
            ));

        let focus_t =
            motion::animated_state_progress("composer-card-focus", is_focused, window, cx);
        let capture_drop_hovered = cx
            .try_global::<crate::shell::floating_capture::FloatingCaptureDropTargets>()
            .is_some_and(|g| {
                g.dragging
                    && matches!(
                        g.hovered,
                        Some(crate::shell::floating_capture::FloatingDropTarget::Composer)
                    )
            });
        let is_home_composer = matches!(self.draft_key, DraftKey::NewSession);
        let mut home_idle_border = palette.border_focus;
        home_idle_border.a = 0.0;
        let card_border_color = if capture_drop_hovered {
            palette.accent_ink
        } else if is_home_composer {
            motion::lerp_hsla(home_idle_border, palette.border_focus, focus_t)
        } else {
            motion::lerp_hsla(palette.border_strong, palette.border_focus, focus_t)
        };
        let card_shadows = if capture_drop_hovered {
            palette.composer_shadows(true)
        } else {
            motion::lerp_shadows(
                &palette.composer_shadows(false),
                &palette.composer_shadows(true),
                focus_t,
            )
        };
        #[cfg(feature = "test-support")]
        if crate::ux_probe::is_enabled() {
            let rgba_val = card_border_color.to_rgb();
            crate::ux_probe::record_composer_style(
                is_focused,
                [rgba_val.r, rgba_val.g, rgba_val.b, rgba_val.a],
                card_shadows.len(),
            );
        }

        let ent_drop = entity.clone();
        let card_width_cell = self.composer_card_width.clone();
        let mut card = div()
            .id("composer-card-zwas1")
            .test_support()
            .a11y_region("composer-card-zwas1", "消息输入卡片")
            .w_full()
            .min_h(px(88.0))
            .p(space::COMPONENT)
            .rounded(radius::ROW)
            .border_1()
            .border_color(card_border_color)
            .bg(palette.bg_workspace)
            .shadow(card_shadows)
            .on_prepaint(move |bounds, window, cx| {
                card_width_cell.set(f32::from(bounds.size.width));
                let visible = bounds.intersect(&window.content_mask().bounds);
                if visible.size.width > px(0.0)
                    && visible.size.height > px(0.0)
                    && cx.has_global::<crate::shell::floating_capture::FloatingCaptureDropTargets>()
                {
                    let g = cx
                        .global_mut::<crate::shell::floating_capture::FloatingCaptureDropTargets>();
                    if g.dock_visible || g.dragging {
                        g.composer_bounds = Some(visible);
                    }
                }
            })
            .flex()
            .flex_col()
            .justify_start()
            .on_action(
                cx.listener(|this, _: &crate::shell::DismissTopSurface, window, cx| {
                    // `InputBaseState::escape` unmarks active IME composition BEFORE propagating `Escape`;
                    // consume that `Escape` here so cancelling IME pinyin never closes popovers or modals!
                    if this.had_active_ime_mark || this.is_ime_composing(window, cx) {
                        this.had_active_ime_mark = false;
                        return;
                    }
                    if !this.dismiss_topmost_popover(window, cx) {
                        cx.propagate();
                    }
                }),
            )
            // Bound actions run before raw key-down. Capture at the card so the
            // input never sees a completion/submit gesture that has been handled.
            .capture_action(cx.listener(|this, action: &Enter, w, cx| {
                if !this.focus_handle(cx).is_focused(w) {
                    return;
                }
                if this.is_ime_composing(w, cx) {
                    cx.stop_propagation();
                    return;
                }
                if action.shift && !action.secondary {
                    return; // Let Textarea insert the line break.
                }
                cx.stop_propagation();
                if !action.secondary && this.completion.is_some() && this.completion_is_current(cx)
                {
                    this.accept_selected_completion(w, cx);
                } else {
                    this.trigger_submit(w, cx);
                }
            }))
            .capture_action(
                cx.listener(|this, _: &MoveUp, w, cx| this.move_completion(false, w, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &MoveDown, w, cx| this.move_completion(true, w, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &IndentInline, w, cx| this.complete_on_tab(w, cx)),
            )
            .capture_action(cx.listener(|this, _: &OutdentInline, w, cx| {
                if !this.focus_handle(cx).is_focused(w) || !this.is_ime_composing(w, cx) {
                    if this.clear_completion() {
                        cx.notify();
                    }
                } else {
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(Self::handle_picker_key))
            .on_drop(move |paths: &ExternalPaths, _, cx| {
                let files: Vec<PathBuf> = paths.paths().to_vec();
                ent_drop.update(cx, |this, cx| {
                    this.attach_image_paths(files, cx);
                });
            });

        let min_input_h = if has_inline_tokens {
            32.0_f32
        } else {
            f32::from(scale::BODY.line_height)
        }
        .max(24.0);
        let cache_snap = *self.input_height_cache.read(cx);
        let target_input_h = if cache_snap.measured_h > 1.0 {
            cache_snap.measured_h.max(min_input_h)
        } else {
            min_input_h
        };
        let resize_policy = if cache_snap.snap_next || !animate_voice {
            Transition::new(Duration::ZERO)
        } else {
            Transition::new(motion::RESIZE).ease(motion::ease_out())
        };
        let input_h_mv = transition_with_status(
            SharedString::from(format!("composer-input-resize-h-{:?}", entity.entity_id())),
            target_input_h,
            resize_policy,
            window,
            cx,
        );
        if cache_snap.snap_next && cache_snap.measured_h > 1.0 {
            self.input_height_cache.update(cx, |s, _| {
                s.snap_next = false;
            });
        }
        let anim_input_h = motion::snap_device_px(input_h_mv.value, scale_factor).max(min_input_h);
        let cache_for_prepaint = self.input_height_cache.clone();

        if let Some(q) = queue_element {
            card = card.child(q);
        }
        let mut lower_col = div()
            .w_full()
            .min_h(px(64.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(space::COMPONENT);
        if let Some(th) = thumbs_element {
            lower_col = lower_col.child(th);
        }
        // Advance 200ms `$text-secondary -> $text-primary` settle fade when active.
        let mut voice_settle_tick: Option<gpui::AnyElement> = None;
        if let Some(fade) = self.voice_settle_fade {
            let raw_t = if animate_voice {
                (fade.started_at.elapsed().as_secs_f32() / 0.2).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if raw_t >= 1.0 {
                self.voice_settle_fade = None;
                self.textarea.update(cx, |st, cx| {
                    if !st.decorations().is_empty() {
                        st.set_decorations(Vec::new(), cx);
                    }
                });
            } else {
                let color = motion::lerp_hsla(
                    palette.text_secondary,
                    palette.text_primary,
                    motion::ease_out()(raw_t),
                );
                let sb = fade.start_byte;
                let eb = fade.end_byte;
                self.textarea.update(cx, |st, cx| {
                    let len = st.content().text().len();
                    if sb < eb && eb <= len {
                        st.set_decorations(
                            vec![TextDecoration::new(
                                sb..eb,
                                HighlightStyle {
                                    color: Some(color),
                                    ..Default::default()
                                },
                            )],
                            cx,
                        );
                    } else {
                        st.set_decorations(Vec::new(), cx);
                    }
                });
                voice_settle_tick = Some(
                    gpui::canvas(
                        |_, window, _| {
                            window.request_animation_frame();
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size(px(0.0))
                    .into_any_element(),
                );
            }
        }
        let voice_caret_guard = is_voice_blocking.then(|| {
            let ta = self.textarea.clone();
            gpui::canvas(
                move |_, _, cx| {
                    let hidden = voice_hidden_caret_editor_style(cx);
                    ta.update(cx, |st, _| st.set_editor_style(hidden));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size(px(0.0))
            .into_any_element()
        });
        lower_col = lower_col
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(anim_input_h))
                    .min_h(px(min_input_h))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .justify_start()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .on_prepaint(move |bounds, window, cx| {
                                let actual_h = f32::from(bounds.size.height);
                                let actual_w = f32::from(bounds.size.width).round();
                                if actual_h <= 1.0 {
                                    return;
                                }
                                let cur = *cache_for_prepaint.read(cx);
                                let width_changed =
                                    cur.last_width > 1.0 && (cur.last_width - actual_w).abs() > 0.5;
                                let height_changed = (cur.measured_h - actual_h).abs() > 0.5;
                                if width_changed || height_changed || cur.last_width <= 1.0 {
                                    let first_measure = cur.measured_h <= 1.0;
                                    cache_for_prepaint.update(cx, |s, _| {
                                        s.last_width = actual_w;
                                        s.measured_h = actual_h;
                                        if first_measure || width_changed {
                                            s.snap_next = true;
                                        }
                                    });
                                    if height_changed {
                                        window.request_animation_frame();
                                    }
                                }
                            })
                            .relative()
                            .when_some(preview.as_ref(), |el, state| {
                                el.child(
                                    make_textarea(state)
                                        .readonly(true)
                                        .tab_index(-1)
                                        .aria_label("语音预览"),
                                )
                            })
                            .child(
                                div()
                                    .when(preview.is_some(), |el| {
                                        el.absolute()
                                            .inset_0()
                                            .occlude()
                                            .opacity(0.0)
                                            .on_mouse_down(
                                                gpui::MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.clear_voice_preview(cx)
                                                }),
                                            )
                                    })
                                    .child(
                                        smooth_wheel_scroll(
                                            &self.textarea_scroll_handle,
                                            &self.textarea_smooth_scroll,
                                            cx.reduce_motion(),
                                            textarea_element,
                                        )
                                        .intercept_capture_lines(true),
                                    ),
                            ),
                    )
                    .when_some(voice_caret_guard, |el, guard| el.child(guard))
                    .when_some(voice_settle_tick, |el, tick| el.child(tick)),
            )
            .child(action_bar);
        card = card.child(lower_col);
        #[cfg(feature = "test-support")]
        if let Some(layer) = crate::ux_probe::bounds_probe_layer("composer", None) {
            card = card.relative().child(layer);
        }

        // Outer relative wrapper (`card` first, upward slash/file completion popover `p2biT` painted above `card`;
        // `d8zzg` and `h5jG6d` anchor directly above their triggers inside `action_bar`).
        let mut wrapper = div().relative().w_full().child(card);

        if let Some(comp_pop) = self.render_completion_popover(
            mono_family,
            &palette,
            kbd_style,
            transparency_enabled,
            scale_factor,
            &entity,
            window,
            cx,
        ) {
            wrapper = wrapper.child(comp_pop);
        }

        wrapper
    }
}

fn voice_hidden_caret_editor_style(cx: &App) -> gpui_kit::base::input::InputEditorStyle {
    let theme = gpui_kit::component::theme::Theme::global(cx);
    gpui_kit::base::input::InputEditorStyle {
        foreground: theme.foreground,
        muted_foreground: theme.muted_foreground,
        background: theme
            .highlight_theme
            .style
            .editor_background
            .unwrap_or(theme.background),
        border: theme.border,
        selection: theme.selection,
        caret: gpui::transparent_black(),
        diagnostics: gpui_kit::base::input::DiagnosticColors {
            error: theme.highlight_theme.style.status.error(cx),
            warning: theme.highlight_theme.style.status.warning(cx),
            info: theme.highlight_theme.style.status.info(cx),
            hint: theme.highlight_theme.style.status.hint(cx),
        },
        highlight_styles: theme.highlight_theme.clone(),
        editor_invisible: theme.highlight_theme.style.editor_invisible,
        editor_active_line: theme.highlight_theme.style.editor_active_line,
        editor_gutter_background: theme.highlight_theme.style.editor_gutter_background,
        fold_icon_renderer: None,
    }
}

fn read_attachment_file(path: &std::path::Path) -> Result<Vec<u8>, ClientError> {
    const LIMIT: usize = cst_client::workspace::MAX_SUBMISSION_IMAGE_BYTES;
    let file = std::fs::File::open(path)
        .map_err(|e| ClientError::InvalidImage(format!("无法读取图片文件：{e}")))?;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ClientError::InvalidImage(format!("无法读取图片字节：{e}")))?;
    if bytes.len() > LIMIT {
        return Err(ClientError::ImageBudgetExceeded(
            "单张图片原始体积超过 12 MiB 上限。".into(),
        ));
    }
    Ok(bytes)
}

fn build_input_content_from_draft(draft: &ComposerDraft) -> InputContent {
    let mut full = String::new();
    let mut pending_spans: Vec<(Range<usize>, UiInlineToken)> = Vec::new();

    for tok in &draft.tokens {
        match tok {
            DraftToken::Command { raw, name } => {
                let start = full.len();
                let tok_str = if raw.is_empty() {
                    name.as_str()
                } else {
                    raw.as_str()
                };
                full.push_str(tok_str);
                let end = full.len();
                let short = name
                    .strip_prefix("/skill:")
                    .or_else(|| name.strip_prefix('/'))
                    .unwrap_or(name.as_str());
                pending_spans.push((
                    start..end,
                    UiInlineToken::new(name.clone(), tok_str.to_owned())
                        .with_label(short.to_owned()),
                ));
                full.push(' ');
            }
            DraftToken::FileRef { path, display_name } => {
                let start = full.len();
                let tok_str = format!("@{path}");
                full.push_str(&tok_str);
                let end = full.len();
                pending_spans.push((
                    start..end,
                    UiInlineToken::new(format!("file:{path}"), tok_str)
                        .with_label(display_name.clone()),
                ));
                full.push(' ');
            }
        }
    }

    full.push_str(&draft.text);

    let mut content = InputContent::new(full);
    for (range, ui_tok) in pending_spans {
        if let Ok(next) = content.clone().with_token(range, ui_tok) {
            content = next;
        }
    }
    content
}

fn projected_draft_offset(content: &InputContent, cursor: usize) -> usize {
    let full = content.text();
    let raw: &str = full.as_ref();
    let cursor = cursor.min(raw.len());
    let hidden: usize = content
        .tokens()
        .iter()
        .filter(|span| !span.token().id().starts_with("file:"))
        .map(|span| {
            let range = span.range();
            let end = range.end + usize::from(raw.as_bytes().get(range.end) == Some(&b' '));
            raw[range.start.min(cursor)..end.min(cursor)]
                .chars()
                .count()
        })
        .sum();
    raw[..cursor].chars().count().saturating_sub(hidden)
}

fn extract_draft_text_and_tokens(content: &InputContent) -> (String, Vec<DraftToken>) {
    let raw = content.text().as_ref();
    let spans = content.tokens();
    if spans.is_empty() {
        return (raw.to_owned(), Vec::new());
    }

    let mut tokens = Vec::with_capacity(spans.len());
    let mut plain = String::with_capacity(raw.len());
    let mut cursor = 0usize;

    for span in spans {
        let r = span.range();
        if r.start > cursor && r.start <= raw.len() {
            plain.push_str(&raw[cursor..r.start]);
        }
        let ui_tok = span.token();
        let id_str = ui_tok.id().as_ref();
        if let Some(file_path) = id_str.strip_prefix("file:") {
            // Keep `@path` inline in `draft.text` so GUI <-> TUI switches and `OutboxItem::from_draft`
            // preserve file references verbatim without dropping them.
            plain.push('@');
            plain.push_str(file_path);
            cursor = r.end.min(raw.len());
        } else {
            tokens.push(DraftToken::Command {
                raw: ui_tok.text().to_string(),
                name: id_str.to_owned(),
            });
            cursor = r.end.min(raw.len());
            if raw[cursor..].starts_with(' ') {
                cursor += 1;
            }
        }
    }
    if cursor < raw.len() {
        plain.push_str(&raw[cursor..]);
    }
    (plain, tokens)
}

fn parse_polish_reason(raw: Option<&str>) -> VoicePolishReason {
    match raw {
        Some("edited_inside") => VoicePolishReason::EditedInside,
        Some("sent") => VoicePolishReason::Sent,
        Some("draft_switched") => VoicePolishReason::DraftSwitched,
        Some("timeout_4s") => VoicePolishReason::Timeout4s,
        Some("no_provider") => VoicePolishReason::NoProvider,
        Some("guard_rejected") | Some("empty_output") | Some("answer_bloat") => {
            VoicePolishReason::GuardRejected
        }
        Some("provider_error") | Some("auth_error") | Some("rate_limited") => {
            VoicePolishReason::ProviderError
        }
        Some("short_bypass") => VoicePolishReason::ShortBypass,
        Some("final_verify_mismatch") => VoicePolishReason::FinalVerifyMismatch,
        Some("disabled") | Some("settings_unavailable") => VoicePolishReason::Disabled,
        _ => VoicePolishReason::NetworkError,
    }
}

fn drain_pcm16_buffer(buf: &Arc<Mutex<Vec<u8>>>, min_bytes: usize) -> Vec<u8> {
    let Ok(mut guard) = buf.lock() else {
        return Vec::new();
    };
    if guard.len() < min_bytes || guard.is_empty() {
        return Vec::new();
    }
    std::mem::take(&mut *guard)
}

fn remove_range_preserving_tokens(
    st: &mut TextareaState,
    range: Range<usize>,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let content = st.content();
    let raw = content.text().to_string();
    let end = range.end.min(raw.len());
    let start = range.start.min(end);
    if !raw.is_char_boundary(start) || !raw.is_char_boundary(end) {
        return;
    }
    let mut next_str = String::with_capacity(raw.len());
    next_str.push_str(&raw[..start]);
    next_str.push_str(&raw[end..]);
    let mut rebuilt = InputContent::new(next_str);
    let removed_len = end - start;
    for existing in content.tokens() {
        let r = existing.range();
        let next_r = if r.end <= start {
            r
        } else if r.start >= end {
            (r.start - removed_len)..(r.end - removed_len)
        } else {
            continue;
        };
        if let Ok(updated) = rebuilt.clone().with_token(next_r, existing.token().clone()) {
            rebuilt = updated;
        }
    }
    st.set_value(rebuilt, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_workspace_path_display_separates_primary_and_parent() {
        assert_eq!(
            split_workspace_path_display("artifacts/2026-11-15/runbook/"),
            ("runbook/", Some("artifacts/2026-11-15"))
        );
        assert_eq!(split_workspace_path_display("runbook/"), ("runbook/", None));
        assert_eq!(
            split_workspace_path_display(r"artifacts\2026-11-15\runbook\"),
            (r"runbook\", Some(r"artifacts\2026-11-15"))
        );
        assert_eq!(
            split_workspace_path_display("app/defaults/models-store.json"),
            ("models-store.json", Some("app/defaults"))
        );
        assert_eq!(
            split_workspace_path_display("AGENTS.md"),
            ("AGENTS.md", None)
        );
        assert_eq!(
            split_workspace_path_display(r"crates\cst-desktop\composer.rs"),
            ("composer.rs", Some(r"crates\cst-desktop"))
        );
        assert_eq!(split_workspace_path_display("/"), ("/", None));
        assert_eq!(split_workspace_path_display(""), ("", None));
    }

    #[test]
    fn shell_is_a_local_command_and_rejects_extra_draft_content() {
        let mut draft = ComposerDraft {
            text: " /SHELL ".into(),
            ..Default::default()
        };
        assert_eq!(shell_submission(&draft), Some(true));
        draft.text = "/shell extra".into();
        assert_eq!(shell_submission(&draft), Some(false));
        draft.text = "/shells".into();
        assert_eq!(shell_submission(&draft), None);
        draft.text = "/shell".into();
        draft.tokens.push(DraftToken::FileRef {
            path: "note".into(),
            display_name: "note".into(),
        });
        assert_eq!(shell_submission(&draft), Some(false));
    }

    #[test]
    fn context_slash_command_is_registered_and_rejects_extra_args() {
        let spec = SLASH_CATALOG
            .iter()
            .find(|s| s.command == "/context")
            .expect("/context must be registered in SLASH_CATALOG");
        assert_eq!(spec.short_label, "context");
        assert!(!spec.is_skill_or_token);
        assert_eq!(icon_for_token_key("context"), IconName::Activity);
        assert_eq!(icon_for_token_key("sys"), IconName::Activity);
        assert_eq!(icon_for_token_key("bitlocker"), IconName::Shield);
        assert_eq!(icon_for_token_key("runbook"), IconName::FileText);
        assert_eq!(icon_for_token_key("eventlog"), IconName::FileClock);

        let mut draft = ComposerDraft {
            text: " /CONTEXT ".into(),
            ..Default::default()
        };
        assert_eq!(context_submission(&draft), Some(true));
        draft.text = "/context extra".into();
        assert_eq!(context_submission(&draft), Some(false));
        draft.text = "/contextual".into();
        assert_eq!(context_submission(&draft), None);
    }

    #[test]
    fn probe_and_cached_voice_pack_use_the_same_wait_state() {
        let mut pkg = cst_client::VoicePackageStatusDto::default();
        assert!(matches!(
            ComposerView::voice_package_notice(&pkg),
            Some(ComposerHostEvent::VoicePackNotInstalled)
        ));
        for state in [
            VoicePackageStateDto::Checking,
            VoicePackageStateDto::Downloading,
            VoicePackageStateDto::Verifying,
        ] {
            pkg.state = state;
            assert!(matches!(
                ComposerView::voice_package_notice(&pkg),
                Some(ComposerHostEvent::TopNotice(_))
            ));
        }
        pkg.installed = true;
        assert!(ComposerView::voice_package_notice(&pkg).is_none());
    }

    #[gpui::test]
    fn voice_respects_ime_and_only_commits_final_text(cx: &mut gpui::TestAppContext) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = ClientHandle::for_snapshot_test(rt.handle(), Default::default());
        cx.update(gpui_kit::init);
        let win = cx.open_window(gpui::size(px(900.0), px(720.0)), move |window, cx| {
            ComposerView::new(client, DraftKey::NewSession, window, cx)
        });
        win.update(cx, |view, window, cx| {
            let op1 = VoiceOpId::new(1).unwrap();
            let op2 = VoiceOpId::new(2).unwrap();
            view.voice_op_seq = 2;
            view.voice_fsm = VoiceFsmState::Recording {
                op_id: op2,
                draft_key: "new".to_owned(),
                started_by_hold: false,
                live_text: String::new(),
                stream_id: None,
            };
            view.voice_recording = Some(Box::new(VoiceRecordingState {
                op_id: op2,
                draft_key: DraftKey::NewSession,
                started_at: Instant::now(),
                handle: None,
                bars: [0.0; VOICE_WAVE_BAR_COUNT],
                elapsed_secs: 0,
                started_by_hotkey_hold: false,
                stream_stop: Arc::new(AtomicBool::new(false)),
            }));
            assert!(!view.finish_voice_start_step(op1, &DraftKey::NewSession, false, cx));
            assert!(view.is_voice_recording());
            assert!(!view.finish_voice_start_step(op2, &DraftKey::NewSession, false, cx));
            assert!(!view.is_voice_recording());
            assert_eq!(
                view.voice_settings.trigger_mode,
                VoiceTriggerModeDto::Toggle
            );
            view.voice_fsm = VoiceFsmState::FlushingLocal {
                op_id: VoiceOpId::new(3).unwrap(),
                draft_key: "new".to_owned(),
                live_text: String::new(),
                stream_id: None,
            };
            assert!(view.is_voice_busy());
            assert!(view.is_voice_blocking_input());
            assert!(!view.is_voice_recording());
            assert!(view.cancel_voice_active(cx));
            assert!(!view.is_voice_busy());

            // Deferred local commit while IME is active (with AI polish off for direct commit).
            view.voice_settings.ai_polish = false;
            view.textarea.update(cx, |st, cx| {
                st.insert("甲😀乙", window, cx);
                EntityInputHandler::replace_and_mark_text_in_range(
                    st,
                    Some(3..3),
                    "pin",
                    None,
                    window,
                    cx,
                );
            });
            assert!(view.is_ime_composing(window, cx));
            let op4 = VoiceOpId::new(4).unwrap();
            view.voice_fsm = VoiceFsmState::FlushingLocal {
                op_id: op4,
                draft_key: "new".to_owned(),
                live_text: String::new(),
                stream_id: None,
            };
            view.pending_voice_commit = Some(PendingVoiceLocalCommit {
                op_id: op4,
                raw_text: "语音".to_owned(),
                segments: Vec::new(),
                speculative_polished: None,
                is_cutoff: false,
            });
            view.textarea.update(cx, |st, cx| {
                EntityInputHandler::replace_text_in_range(st, None, "", window, cx);
            });
        })
        .unwrap();
        win.update(cx, |view, window, cx| {
            assert!(view.pending_voice_commit.is_none());
            assert!(!view.is_ime_composing(window, cx));
            view.remove_inline_token_span(1..4, window, cx);
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                "甲😀语音乙"
            );
            view.client.with_workspace(|ws| {
                assert_eq!(ws.draft(&DraftKey::NewSession).unwrap().text, "甲😀语音乙")
            });
            // Verify live streaming partial preview renders in secondary color and leaves draft untouched until commit.
            view.render_live_voice_preview("正在", window, cx);
            assert_eq!(
                view.voice_live_span
                    .as_ref()
                    .unwrap()
                    .preview
                    .read(cx)
                    .content()
                    .text()
                    .as_ref(),
                "甲😀语音正在乙"
            );
            assert_eq!(
                view.voice_live_span
                    .as_ref()
                    .unwrap()
                    .preview
                    .read(cx)
                    .decorations()
                    .len(),
                1
            );
            view.render_live_voice_preview("正在流式识别", window, cx);
            assert_eq!(
                view.voice_live_span
                    .as_ref()
                    .unwrap()
                    .preview
                    .read(cx)
                    .content()
                    .text()
                    .as_ref(),
                "甲😀语音正在流式识别乙"
            );
            view.client.with_workspace(|ws| {
                assert_eq!(ws.draft(&DraftKey::NewSession).unwrap().text, "甲😀语音乙");
            });
            view.revert_live_voice_span(cx);
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                "甲😀语音乙"
            );
            let _ = view.insert_transcribed_text("最终", window, cx);
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                "甲😀语音最终乙"
            );
            assert!(view.voice_live_span.is_none());
            view.render_live_voice_preview("未确认", window, cx);
            view.cancel_voice_all(cx);
            assert!(view.voice_live_span.is_none());
            view.client.with_workspace(|ws| {
                assert_eq!(
                    ws.draft(&DraftKey::NewSession).unwrap().text,
                    "甲😀语音最终乙"
                );
            });
        })
        .unwrap();
    }

    #[gpui::test]
    fn voice_two_layer_cutoff_tracked_span_and_4s_timeout(cx: &mut gpui::TestAppContext) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = ClientHandle::for_snapshot_test(rt.handle(), Default::default());
        cx.update(gpui_kit::init);
        let win = cx.open_window(gpui::size(px(900.0), px(720.0)), move |window, cx| {
            ComposerView::new(client, DraftKey::NewSession, window, cx)
        });
        win.update(cx, |view, window, cx| {
            view.voice_settings.ai_polish = true;
            view.textarea.update(cx, |st, cx| {
                st.insert("前缀 后缀", window, cx);
                let mid = "前缀 ".len();
                st.set_selected_range(0..mid, cx);
            });

            // 1. Recording + partial text -> stop_voice_cutoff (■ / Esc) keeps text & enters Polishing.
            let op_id = view.next_voice_op_id();
            view.dispatch_voice_fsm(
                VoiceFsmEvent::StartRecording {
                    op_id,
                    draft_key: "new".to_owned(),
                    started_by_hold: false,
                },
                window,
                cx,
            );
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PartialTranscript {
                    op_id,
                    text: "嗯就是那个帮我看下".to_owned(),
                },
                window,
                cx,
            );
            assert!(view.is_voice_recording());
            assert!(view.is_voice_blocking_input());

            assert!(view.stop_voice_cutoff(window, cx));
            assert!(view.is_voice_polishing());
            // Caret is restored and Send is unlocked during Polishing.
            assert!(!view.is_voice_blocking_input());
            // Esc during Polishing is non-interruptible.
            assert!(!view.dismiss_topmost_popover(window, cx));
            assert!(view.is_voice_polishing());
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                "前缀 嗯就是那个帮我看下后缀"
            );
            assert_eq!(view.textarea.read(cx).decorations().len(), 1);

            // 2. Edit strictly before the pending span -> span shifts, remains Polishing.
            view.textarea.update(cx, |st, cx| {
                st.set_selected_range(0..0, cx);
            });
            view.reconcile_polishing_editor_change(window, cx);
            view.textarea.update(cx, |st, cx| {
                st.insert("新增", window, cx);
            });
            view.reconcile_polishing_editor_change(window, cx);
            assert!(view.is_voice_polishing());
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                "新增前缀 嗯就是那个帮我看下后缀"
            );

            // 3. Cloud polish returns Markdown list -> replaces ONLY the shifted voice span!
            let (editor_text, sel_start, sel_end) = view.snapshot_editor_utf16(cx);
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PolishResponse {
                    op_id,
                    draft_key: "new".to_owned(),
                    polished_text: Some("1. 检查磁盘\n2. 检查驱动".to_owned()),
                    fallback_reason: None,
                    editor_text,
                    sel_start,
                    sel_end,
                    ime_composing: false,
                },
                window,
                cx,
            );
            assert!(!view.is_voice_busy());
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                "新增前缀 1. 检查磁盘\n2. 检查驱动后缀"
            );

            // 4. Inside-span edit immediately invalidates Polishing.
            let op2 = view.next_voice_op_id();
            view.dispatch_voice_fsm(
                VoiceFsmEvent::StartRecording {
                    op_id: op2,
                    draft_key: "new".to_owned(),
                    started_by_hold: false,
                },
                window,
                cx,
            );
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PartialTranscript {
                    op_id: op2,
                    text: "请帮我测试一下这段文本".to_owned(),
                },
                window,
                cx,
            );
            assert!(view.stop_voice_cutoff(window, cx));
            assert!(view.is_voice_polishing());
            let inside_byte = view
                .textarea
                .read(cx)
                .content()
                .text()
                .find("文本")
                .unwrap();
            view.textarea.update(cx, |st, cx| {
                st.set_selected_range(inside_byte..inside_byte, cx);
            });
            view.reconcile_polishing_editor_change(window, cx);
            view.textarea.update(cx, |st, cx| {
                st.insert("改", window, cx);
            });
            view.reconcile_polishing_editor_change(window, cx);
            assert!(!view.is_voice_busy());
            assert!(view.textarea.read(cx).decorations().is_empty());

            // 5. 4-second local timeout silently keeps local text and returns to Idle.
            let op3 = view.next_voice_op_id();
            view.dispatch_voice_fsm(
                VoiceFsmEvent::StartRecording {
                    op_id: op3,
                    draft_key: "new".to_owned(),
                    started_by_hold: false,
                },
                window,
                cx,
            );
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PartialTranscript {
                    op_id: op3,
                    text: "请帮我测试四秒超时兜底".to_owned(),
                },
                window,
                cx,
            );
            assert!(view.stop_voice_cutoff(window, cx));
            assert!(view.is_voice_polishing());
            let before_timeout = view.textarea.read(cx).content().text().to_string();
            view.voice_polish_started_at = Some(Instant::now() - Duration::from_secs(4));
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PolishResponse {
                    op_id: op3,
                    draft_key: "new".into(),
                    polished_text: Some("迟到的结果".into()),
                    fallback_reason: None,
                    editor_text: before_timeout.clone(),
                    sel_start: 0,
                    sel_end: 0,
                    ime_composing: false,
                },
                window,
                cx,
            );
            assert!(!view.is_voice_busy());
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                before_timeout.as_str()
            );

            // 6. Short pure-Chinese utterance (<= 5 chars) bypasses Polishing directly to Idle.
            let op4 = view.next_voice_op_id();
            view.dispatch_voice_fsm(
                VoiceFsmEvent::StartRecording {
                    op_id: op4,
                    draft_key: "new".to_owned(),
                    started_by_hold: false,
                },
                window,
                cx,
            );
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PartialTranscript {
                    op_id: op4,
                    text: "排查蓝屏".to_owned(),
                },
                window,
                cx,
            );
            assert!(view.stop_voice_cutoff(window, cx));
            assert!(!view.is_voice_busy());
            assert!(view.textarea.read(cx).content().text().contains("排查蓝屏"));

            // 7. Polish response arriving during active IME composition is deferred and applied
            //    immediately when IME finishes via `replace_text_in_range` (no lost `had_active_ime_mark`).
            view.textarea.update(cx, |st, cx| {
                st.set_value("", window, cx);
            });
            let op5 = view.next_voice_op_id();
            view.dispatch_voice_fsm(
                VoiceFsmEvent::StartRecording {
                    op_id: op5,
                    draft_key: "new".to_owned(),
                    started_by_hold: false,
                },
                window,
                cx,
            );
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PartialTranscript {
                    op_id: op5,
                    text: "呃查一下系统蓝屏".to_owned(),
                },
                window,
                cx,
            );
            assert!(view.stop_voice_cutoff(window, cx));
            assert!(view.is_voice_polishing());
            // Start IME composition after the pending span, then flush GPUI events so
            // `on_textarea_event` + `observe_in` observe the active mark across frames.
            view.textarea.update(cx, |st, cx| {
                let end_b = st.content().text().len();
                st.set_selected_range(end_b..end_b, cx);
                EntityInputHandler::replace_and_mark_text_in_range(
                    st, None, "xiexie", None, window, cx,
                );
            });
            assert!(view.is_ime_composing(window, cx));
        })
        .unwrap();
        win.update(cx, |view, window, cx| {
            let op5 = match &view.voice_fsm {
                VoiceFsmState::Polishing { op_id, .. } => *op_id,
                other => panic!("expected Polishing during IME, got {other:?}"),
            };
            let (ed_txt, ss, se) = view.snapshot_editor_utf16(cx);
            view.dispatch_voice_fsm(
                VoiceFsmEvent::PolishResponse {
                    op_id: op5,
                    draft_key: "new".to_owned(),
                    polished_text: Some("查一下系统蓝屏。".to_owned()),
                    fallback_reason: None,
                    editor_text: ed_txt,
                    sel_start: ss,
                    sel_end: se,
                    ime_composing: true,
                },
                window,
                cx,
            );
            assert!(view.is_voice_polishing());
            // Late 4s timeout must be ignored while `deferred_result` is held.
            view.dispatch_voice_fsm(VoiceFsmEvent::PolishTimeout4s { op_id: op5 }, window, cx);
            assert!(view.is_voice_polishing());
            // Commit IME text: `on_textarea_event` / `observe_in` must apply deferred polish.
            view.textarea.update(cx, |st, cx| {
                EntityInputHandler::replace_text_in_range(st, None, "谢谢", window, cx);
            });
        })
        .unwrap();
        win.update(cx, |view, _window, cx| {
            assert!(!view.is_voice_busy());
            assert_eq!(
                view.textarea.read(cx).content().text().as_ref(),
                "查一下系统蓝屏。谢谢"
            );
            let token = "@private.txt";
            let content = InputContent::new(format!("{token} 说明😀"))
                .with_token(
                    0..token.len(),
                    UiInlineToken::new("file:private.txt", token),
                )
                .unwrap();
            let end = content.text().encode_utf16().count();
            view.textarea
                .update(cx, |st, cx| st.set_value(content, _window, cx));
            assert_eq!(
                view.extract_context_prefix_before(end, cx).as_deref(),
                Some("说明😀")
            );
            let op_id = view.next_voice_op_id();
            view.voice_fsm = VoiceFsmState::Polishing {
                op_id,
                draft_key: "new".into(),
                span: PendingPolishSpan::new(0, token).unwrap(),
                deferred_result: None,
            };
            let mut settings = view.voice_settings.clone();
            settings.ai_polish = false;
            view.sync_voice_settings(settings, None, cx);
            assert!(!view.is_voice_busy());
        })
        .unwrap();
    }
}
