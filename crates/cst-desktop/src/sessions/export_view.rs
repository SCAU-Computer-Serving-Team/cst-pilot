use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Local};
use cst_client::ClientHandle;
use cst_client::tool_presenter::{ToolCallInput, ToolResultInput, map_special_tool, map_tool};
use gpui::{
    AnyElement, Bounds, FontWeight, Hsla, Image, ImageSource, KeyDownEvent, ListAlignment,
    ListState, MouseMoveEvent, ObjectFit, Pixels, Point, img,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::{ElementExt, Icon};
use gpui_kit::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, StyledImage, Task, TestSupportExt,
    Window, div, px,
};
use serde_json::Value;

use crate::accessibility::A11yElementExt as _;
use crate::theme::kbd_focus::{
    KbdBoundsTracker, KbdControlSpec, KbdRailPlacement, KbdTone, pointer_moved_past_threshold,
    render_gliding_control_indicator,
};
use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_list};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, motion, radius,
    scale, space,
};

const SLOT_FMT_PNG: usize = 0;
const SLOT_FMT_WEBP: usize = 1;
const SLOT_FMT_JPEG: usize = 2;
const SLOT_FMT_HTML: usize = 3;
const SLOT_PRESET_LOW: usize = 4;
const SLOT_PRESET_MEDIUM: usize = 5;
const SLOT_PRESET_HIGH: usize = 6;
const SLOT_PRESET_LOSSLESS: usize = 7;
const SLOT_THEME_LIGHT: usize = 8;
const SLOT_THEME_DARK: usize = 9;
const SLOT_CHK_THINK: usize = 10;
const SLOT_CHK_TOOLS: usize = 11;
const SLOT_BTN_SAVE: usize = 12;
const SLOT_BTN_OPEN: usize = 13;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportFocusRow {
    Format,
    Preset,
    Theme,
    Thinking,
    Tools,
    Save,
    Open,
}
use crate::tools::normal_card::render_normal_tool_card_with_args;
use crate::tools::{SpecialToolDispatchProps, render_special_tool_component};
use crate::workbench::image_viewer::gpui_image_from_bytes;
use crate::workbench::markdown_view::{
    MarkdownStreamStore, build_markdown_style_inert, render_assistant_markdown_inert,
};
use crate::workbench::turn_segments::{
    ConversationPart, ImageContentPart, SpecialToolKind, ToolResults, Turn, extract_message_text,
    extract_user_images, group_turns_and_results, split_turn,
};

fn decode_preview_image(mime_type: &str, data_b64: &str) -> Option<Arc<Image>> {
    let trimmed = data_b64.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .ok()?;
    Some(gpui_image_from_bytes(mime_type, bytes))
}

fn decode_image_part(part: &ImageContentPart) -> Option<Arc<Image>> {
    decode_preview_image(&part.mime_type, part.data_base64.as_deref()?)
}

struct ExportParsedPreview {
    title: String,
    captured_at_display: String,
    turns: Vec<Turn>,
    tool_results: ToolResults,
    runbook_executions: Vec<cst_client::RunbookExecutionDto>,
    user_images: BTreeMap<usize, Vec<Arc<Image>>>,
    assistant_images: BTreeMap<(usize, usize), Arc<Image>>,
    codemode_images: BTreeMap<String, Vec<Option<Arc<Image>>>>,
}

impl ExportParsedPreview {
    fn from_snapshot(snap: &Value) -> Option<Self> {
        let entries = snap.get("entries").and_then(Value::as_array)?;
        if entries.is_empty() {
            return None;
        }
        let title = snap
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("会话导出")
            .to_owned();
        let captured_at_display = snap
            .get("capturedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| {
                dt.with_timezone(&Local)
                    .format("%Y/%m/%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_else(|| Local::now().format("%Y/%m/%d %H:%M:%S").to_string());
        let runbook_executions: Vec<cst_client::RunbookExecutionDto> = snap
            .get("runbookExecutions")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let (turns, tool_results) = group_turns_and_results(entries);
        let mut user_images = BTreeMap::new();
        let mut assistant_images = BTreeMap::new();
        let mut codemode_images = BTreeMap::new();

        for (t_idx, turn) in turns.iter().enumerate() {
            if let Some(ref u) = turn.user {
                let imgs: Vec<Arc<Image>> =
                    extract_user_images(u.raw.get("message").unwrap_or(&u.raw))
                        .iter()
                        .filter_map(decode_image_part)
                        .collect();
                if !imgs.is_empty() {
                    user_images.insert(t_idx, imgs);
                }
            }
            if !turn.assistants.is_empty() {
                let split = split_turn(&turn.assistants);
                for (p_idx, part) in split.process.iter().enumerate() {
                    match &part.part {
                        ConversationPart::Image(img_part) => {
                            if let Some(decoded) = decode_image_part(img_part) {
                                assistant_images.insert((t_idx, p_idx), decoded);
                            }
                        }
                        ConversationPart::Special {
                            kind: SpecialToolKind::Codemode,
                            call,
                        } => {
                            if let Some(res_val) = tool_results.for_special(
                                SpecialToolKind::Codemode,
                                &part.entry_key,
                                &call.id,
                            ) && let Some(arr) = res_val.get("content").and_then(Value::as_array)
                            {
                                let imgs: Vec<Option<Arc<Image>>> = arr
                                    .iter()
                                    .filter(|b| {
                                        b.get("type").and_then(Value::as_str) == Some("image")
                                    })
                                    .map(|b| {
                                        let mime = b
                                            .get("mimeType")
                                            .and_then(Value::as_str)
                                            .unwrap_or("image/png");
                                        let data = b.get("data").and_then(Value::as_str)?;
                                        decode_preview_image(mime, data)
                                    })
                                    .collect();
                                if !imgs.is_empty() {
                                    codemode_images.insert(call.id.clone(), imgs);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Some(Self {
            title,
            captured_at_display,
            turns,
            tool_results,
            runbook_executions,
            user_images,
            assistant_images,
            codemode_images,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormatChoice {
    Png,
    Webp,
    Jpeg,
    Html,
}

impl ExportFormatChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Jpeg => "jpeg",
            Self::Html => "html",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Webp => "WebP",
            Self::Jpeg => "JPEG",
            Self::Html => "HTML",
        }
    }

    pub fn is_image(self) -> bool {
        !matches!(self, Self::Html)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportDocTheme {
    Light,
    Dark,
}

impl ExportDocTheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn palette(self) -> DesktopPalette {
        match self {
            Self::Light => DesktopPalette::light(),
            Self::Dark => DesktopPalette::dark(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ExportViewEvent {
    BackToChat,
    ExportCompleted,
    Notice(String),
    ErrorMessage(String),
}

/// Session Export & Native Read-Only Preview (`cst-pilot-desktop.pen` 「02 · 会话管理」 `Y8hs0` -> `hesLq` + `Ntay1`):
/// Top full-width `44px` `hesLq` header + `24px` dual-column body (`264px` `ER02w` options + `eGkN1` independent-theme preview).
pub struct ExportView {
    client: ClientHandle,
    session_id: String,
    format: ExportFormatChoice,
    global_default_preset: Option<cst_image::CompressionPreset>,
    user_override_preset: Option<cst_image::CompressionPreset>,
    doc_theme: ExportDocTheme,
    include_thinking: bool,
    include_tools: bool,
    preview_data: Option<Arc<ExportParsedPreview>>,
    preview_failed: bool,
    preview_task: Option<Task<()>>,
    preview_markdown_store: MarkdownStreamStore,
    preview_generation: u64,
    capture_defaults_task: Option<Task<()>>,
    export_task: Option<Task<()>>,
    export_error: Option<String>,
    open_directory_task: Option<Task<()>>,
    last_completed_export_id: Option<String>,
    last_completed_dir: Option<String>,
    last_completed_file_count: usize,
    preview_reveal: motion::SurfaceReveal,
    preview_list_state: ListState,
    preview_smooth_scroll: SmoothWheelController,
    focus_handle: FocusHandle,
    keyboard_active: bool,
    focus_idx: usize,
    last_pointer_pos: Option<Point<Pixels>>,
    bounds_tracker: KbdBoundsTracker<14>,
}

impl EventEmitter<ExportViewEvent> for ExportView {}

impl ExportView {
    pub fn new(client: ClientHandle, session_id: String, cx: &mut Context<Self>) -> Self {
        let initial_doc_theme = if DesktopThemeGlobal::current(cx).palette.mode.is_dark() {
            ExportDocTheme::Dark
        } else {
            ExportDocTheme::Light
        };
        let mut this = Self {
            client,
            session_id,
            format: ExportFormatChoice::Png,
            global_default_preset: None,
            user_override_preset: None,
            doc_theme: initial_doc_theme,
            include_thinking: false,
            include_tools: true,
            preview_data: None,
            preview_failed: false,
            preview_task: None,
            preview_markdown_store: MarkdownStreamStore::default(),
            preview_generation: 0,
            capture_defaults_task: None,
            export_task: None,
            export_error: None,
            open_directory_task: None,
            last_completed_export_id: None,
            last_completed_dir: None,
            last_completed_file_count: 1,
            preview_reveal: motion::SurfaceReveal::default(),
            preview_list_state: ListState::new(0, ListAlignment::Top, px(640.0)),
            preview_smooth_scroll: SmoothWheelController::new(),
            focus_handle: cx.focus_handle(),
            keyboard_active: false,
            focus_idx: 0,
            last_pointer_pos: None,
            bounds_tracker: KbdBoundsTracker::new(),
        };
        this.load_global_capture_defaults(cx);
        this.reload_preview(cx);
        this
    }

    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.keyboard_active = false;
        self.last_pointer_pos = None;
        cx.notify();
    }

    pub(crate) fn focus_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.keyboard_active = true;
        self.focus_idx = 0;
        self.last_pointer_pos = Some(window.mouse_position());
        cx.notify();
    }

    pub fn keyboard_active(&self) -> bool {
        self.keyboard_active
    }

    pub fn focus_index(&self) -> usize {
        self.focus_idx
    }

    pub fn format_choice(&self) -> ExportFormatChoice {
        self.format
    }

    pub fn doc_theme_choice(&self) -> ExportDocTheme {
        self.doc_theme
    }

    pub fn include_thinking(&self) -> bool {
        self.include_thinking
    }

    pub fn include_tools(&self) -> bool {
        self.include_tools
    }

    pub fn is_exporting(&self) -> bool {
        self.export_task.is_some()
    }

    pub fn is_opening_directory(&self) -> bool {
        self.open_directory_task.is_some()
    }

    fn clamp_preset_for_format(
        format: ExportFormatChoice,
        preset: Option<cst_image::CompressionPreset>,
    ) -> Option<cst_image::CompressionPreset> {
        if !format.is_image() {
            return None;
        }
        preset.map(|p| {
            if format == ExportFormatChoice::Jpeg && p == cst_image::CompressionPreset::Lossless {
                cst_image::CompressionPreset::High
            } else {
                p
            }
        })
    }

    /// 供界面高亮展示的有效质量档（仅临时映射 JPEG 的无损回退，不覆写原始默认或用户选择，P1-12）。
    fn displayed_preset(&self) -> Option<cst_image::CompressionPreset> {
        Self::clamp_preset_for_format(
            self.format,
            self.user_override_preset.or(self.global_default_preset),
        )
    }

    /// 供提交导出请求的显式覆盖参数：未手动修改时返回 `None`，交由服务端按权威配置解析（P1-12）。
    fn submitted_preset_override(&self) -> Option<String> {
        Self::clamp_preset_for_format(self.format, self.user_override_preset)
            .map(|p| p.as_str().to_owned())
    }

    fn load_global_capture_defaults(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.capture_defaults_task = Some(cx.spawn(async move |weak, cx| {
            let res = client.get_capture_settings().await;
            let _ = weak.update(cx, |this, cx| {
                this.capture_defaults_task = None;
                if let Ok(val) = res
                    && let Some(settings_val) = val.get("settings")
                    && let Ok(parsed) =
                        serde_json::from_value::<cst_capture::CaptureSettings>(settings_val.clone())
                {
                    let base = if parsed.export_compress_enabled {
                        parsed.compression.preset
                    } else {
                        cst_image::CompressionPreset::Lossless
                    };
                    this.global_default_preset = Some(base);
                    cx.notify();
                }
            });
        }));
    }

    fn visible_focus_rows(&self) -> Vec<ExportFocusRow> {
        let mut rows = vec![ExportFocusRow::Format];
        if self.format.is_image() {
            rows.push(ExportFocusRow::Preset);
        }
        rows.push(ExportFocusRow::Theme);
        rows.push(ExportFocusRow::Thinking);
        rows.push(ExportFocusRow::Tools);
        rows.push(ExportFocusRow::Save);
        if self.last_completed_export_id.is_some() {
            rows.push(ExportFocusRow::Open);
        }
        rows
    }

    fn focus_idx_of(&self, target: ExportFocusRow) -> usize {
        self.visible_focus_rows()
            .iter()
            .position(|row| *row == target)
            .unwrap_or(0)
    }

    fn active_focus_row(&self) -> Option<ExportFocusRow> {
        let rows = self.visible_focus_rows();
        rows.get(self.focus_idx.min(rows.len().saturating_sub(1)))
            .copied()
    }

    fn current_kbd_spec(&self) -> Option<KbdControlSpec> {
        if !self.keyboard_active {
            return None;
        }
        let row = self.active_focus_row()?;
        let (slot, tone, rail) = match row {
            ExportFocusRow::Format => (
                match self.format {
                    ExportFormatChoice::Png => SLOT_FMT_PNG,
                    ExportFormatChoice::Webp => SLOT_FMT_WEBP,
                    ExportFormatChoice::Jpeg => SLOT_FMT_JPEG,
                    ExportFormatChoice::Html => SLOT_FMT_HTML,
                },
                KbdTone::Neutral,
                KbdRailPlacement::BottomCenter,
            ),
            ExportFocusRow::Preset => (
                match self
                    .displayed_preset()
                    .unwrap_or(cst_image::CompressionPreset::Medium)
                {
                    cst_image::CompressionPreset::Low => SLOT_PRESET_LOW,
                    cst_image::CompressionPreset::Medium => SLOT_PRESET_MEDIUM,
                    cst_image::CompressionPreset::High => SLOT_PRESET_HIGH,
                    cst_image::CompressionPreset::Lossless => SLOT_PRESET_LOSSLESS,
                },
                KbdTone::Neutral,
                KbdRailPlacement::BottomCenter,
            ),
            ExportFocusRow::Theme => (
                match self.doc_theme {
                    ExportDocTheme::Light => SLOT_THEME_LIGHT,
                    ExportDocTheme::Dark => SLOT_THEME_DARK,
                },
                KbdTone::Neutral,
                KbdRailPlacement::BottomCenter,
            ),
            ExportFocusRow::Thinking => (
                SLOT_CHK_THINK,
                KbdTone::Neutral,
                KbdRailPlacement::LeftInside,
            ),
            ExportFocusRow::Tools => (
                SLOT_CHK_TOOLS,
                KbdTone::Neutral,
                KbdRailPlacement::LeftInside,
            ),
            ExportFocusRow::Save => (
                SLOT_BTN_SAVE,
                KbdTone::Accent,
                KbdRailPlacement::LeftOutside,
            ),
            ExportFocusRow::Open => (
                SLOT_BTN_OPEN,
                KbdTone::Neutral,
                KbdRailPlacement::LeftOutside,
            ),
        };
        Some(KbdControlSpec {
            slot,
            corner_radius: 4.0,
            tone,
            rail,
        })
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.keyboard_active
            && pointer_moved_past_threshold(&mut self.last_pointer_pos, event.position)
        {
            self.keyboard_active = false;
            cx.notify();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mods = event.keystroke.modifiers;
        let plain_or_shift = !mods.control && !mods.alt && !mods.platform && !mods.function;
        if !plain_or_shift || !self.focus_handle.is_focused(window) {
            return;
        }
        let key = event.keystroke.key.as_str();
        let rows = self.visible_focus_rows();
        let max_idx = rows.len().saturating_sub(1);
        let cur = self.focus_idx.min(max_idx);
        let cur_row = rows.get(cur).copied();
        if mods.shift {
            return;
        }
        let handled = match key {
            "up" => {
                self.focus_idx = if self.keyboard_active {
                    cur.saturating_sub(1)
                } else {
                    cur
                };
                self.keyboard_active = true;
                self.last_pointer_pos = Some(window.mouse_position());
                true
            }
            "down" => {
                self.focus_idx = if self.keyboard_active {
                    (cur + 1).min(max_idx)
                } else {
                    cur
                };
                self.keyboard_active = true;
                self.last_pointer_pos = Some(window.mouse_position());
                true
            }
            "home" => {
                self.focus_idx = 0;
                self.keyboard_active = true;
                self.last_pointer_pos = Some(window.mouse_position());
                true
            }
            "end" => {
                self.focus_idx = max_idx;
                self.keyboard_active = true;
                self.last_pointer_pos = Some(window.mouse_position());
                true
            }
            "left" | "right" => {
                self.focus_idx = cur;
                self.keyboard_active = true;
                self.last_pointer_pos = Some(window.mouse_position());
                let is_left = key == "left";
                match cur_row {
                    Some(ExportFocusRow::Format) => {
                        let order: &[ExportFormatChoice] = &[
                            ExportFormatChoice::Png,
                            ExportFormatChoice::Webp,
                            ExportFormatChoice::Jpeg,
                            ExportFormatChoice::Html,
                        ];
                        let idx = order.iter().position(|f| *f == self.format).unwrap_or(0);
                        let next = if is_left {
                            order[idx.saturating_sub(1)]
                        } else {
                            order[(idx + 1).min(order.len() - 1)]
                        };
                        if self.format != next {
                            self.format = next;
                            self.reload_preview(cx);
                        }
                    }
                    Some(ExportFocusRow::Preset) => {
                        let order: &[cst_image::CompressionPreset] =
                            if self.format == ExportFormatChoice::Jpeg {
                                &[
                                    cst_image::CompressionPreset::Low,
                                    cst_image::CompressionPreset::Medium,
                                    cst_image::CompressionPreset::High,
                                ]
                            } else {
                                &[
                                    cst_image::CompressionPreset::Low,
                                    cst_image::CompressionPreset::Medium,
                                    cst_image::CompressionPreset::High,
                                    cst_image::CompressionPreset::Lossless,
                                ]
                            };
                        let current = self
                            .displayed_preset()
                            .unwrap_or(cst_image::CompressionPreset::Medium);
                        let idx = order.iter().position(|p| *p == current).unwrap_or(0);
                        let next = if is_left {
                            order[idx.saturating_sub(1)]
                        } else {
                            order[(idx + 1).min(order.len() - 1)]
                        };
                        self.user_override_preset = Some(next);
                    }
                    Some(ExportFocusRow::Theme) => {
                        let next = if is_left {
                            ExportDocTheme::Light
                        } else {
                            ExportDocTheme::Dark
                        };
                        if self.doc_theme != next {
                            self.doc_theme = next;
                            self.reload_preview(cx);
                        }
                    }
                    _ => {}
                }
                true
            }
            "enter" | "space" => {
                self.focus_idx = cur;
                self.keyboard_active = true;
                self.last_pointer_pos = Some(window.mouse_position());
                match cur_row {
                    Some(ExportFocusRow::Thinking) => {
                        self.include_thinking = !self.include_thinking;
                        self.reload_preview(cx);
                    }
                    Some(ExportFocusRow::Tools) => {
                        self.include_tools = !self.include_tools;
                        self.reload_preview(cx);
                    }
                    Some(ExportFocusRow::Save) => self.start_generate_and_save(cx),
                    Some(ExportFocusRow::Open) => {
                        self.open_export_directory(false, cx);
                    }
                    _ => {}
                }
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn set_session_id(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.stop();
        self.session_id = session_id;
        self.global_default_preset = None;
        self.user_override_preset = None;
        self.load_global_capture_defaults(cx);
        self.reload_preview(cx);
    }

    pub(crate) fn stop(&mut self) {
        // Dropping the tasks cancels UI polling and prevents obsolete jobs from opening Explorer.
        // An export already accepted by the service may still finish writing its files.
        self.preview_task = None;
        self.capture_defaults_task = None;
        self.export_task = None;
        self.open_directory_task = None;
        self.preview_data = None;
        self.preview_failed = false;
        self.export_error = None;
        self.preview_markdown_store = MarkdownStreamStore::default();
        self.preview_smooth_scroll.cancel();
        self.preview_list_state.reset(0);
        self.last_completed_export_id = None;
        self.last_completed_dir = None;
        self.preview_reveal.clear();
        self.keyboard_active = false;
        self.focus_idx = 0;
        self.last_pointer_pos = None;
        self.bounds_tracker.clear();
    }

    /// Keep the previous preview mounted until the latest request settles.
    pub fn reload_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_task = None;
        cx.notify();
        if self.session_id.is_empty() {
            return;
        }

        let client = self.client.clone();
        let sid = self.session_id.clone();
        let fmt = self.format.as_str().to_owned();
        let thm = self.doc_theme.as_str().to_owned();
        let inc_think = self.include_thinking;
        let inc_tools = self.include_tools;

        self.preview_task = Some(cx.spawn(async move |weak, cx| {
            let res = client
                .preview_session_export(sid, fmt, thm, inc_think, inc_tools)
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.preview_task = None;
                this.preview_failed = false;
                this.preview_data = match res {
                    Ok(snapshot) => {
                        this.preview_generation = this.preview_generation.wrapping_add(1);
                        this.preview_markdown_store = MarkdownStreamStore::default();
                        let parsed = ExportParsedPreview::from_snapshot(&snapshot).map(Arc::new);
                        if let Some(ref data) = parsed {
                            this.preview_smooth_scroll.cancel();
                            this.preview_list_state.reset(1 + data.turns.len());
                            this.preview_reveal
                                .start(Duration::from_millis(180), 4.0, 0.25, cx);
                        } else {
                            this.preview_smooth_scroll.cancel();
                            this.preview_list_state.reset(0);
                        }
                        parsed
                    }
                    Err(err) if err.code() == "empty_export" => {
                        this.preview_smooth_scroll.cancel();
                        this.preview_list_state.reset(0);
                        None
                    }
                    Err(err) => {
                        this.preview_failed = true;
                        this.preview_smooth_scroll.cancel();
                        this.preview_list_state.reset(0);
                        cx.emit(ExportViewEvent::ErrorMessage(err.to_string()));
                        None
                    }
                };
                cx.notify();
            });
        }));
    }

    fn start_generate_and_save(&mut self, cx: &mut Context<Self>) {
        if self.export_task.is_some()
            || self.open_directory_task.is_some()
            || self.session_id.is_empty()
        {
            return;
        }

        self.export_error = None;
        let client = self.client.clone();
        let sid = self.session_id.clone();
        let fmt = self.format.as_str().to_owned();
        let thm = self.doc_theme.as_str().to_owned();
        let inc_think = self.include_thinking;
        let inc_tools = self.include_tools;
        let compression_preset = self.submitted_preset_override();

        self.export_task = Some(cx.spawn(async move |weak, cx| {
            let result = async {
                let created = client
                    .create_session_export_with_compression(
                        sid,
                        fmt,
                        thm,
                        inc_think,
                        inc_tools,
                        compression_preset,
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                let job_id = created
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or("导出任务 ID 无效。")?;
                let mut job = created.clone();
                // Server export timeout is 120s; poll up to 124s (620 × 200ms) so server errors surface cleanly.
                for _ in 0..620 {
                    if let Some((dir, file_count)) = completed_export(&job)? {
                        return Ok((job_id.to_owned(), dir, file_count));
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(200))
                        .await;
                    job = client
                        .get_export_job(job_id.to_owned())
                        .await
                        .map_err(|err| err.to_string())?;
                }
                completed_export(&job)?
                    .map(|(dir, file_count)| (job_id.to_owned(), dir, file_count))
                    .ok_or_else(|| "等待导出任务超时。".into())
            }
            .await;

            let _ = weak.update(cx, |this, cx| {
                this.export_task = None;
                match result {
                    Ok((id, dir, file_count)) => {
                        this.export_error = None;
                        this.last_completed_export_id = Some(id);
                        this.last_completed_dir = dir;
                        this.last_completed_file_count = file_count;
                        cx.emit(ExportViewEvent::ExportCompleted);
                        this.open_export_directory(true, cx);
                    }
                    Err(msg) => {
                        this.export_error = Some(msg);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn open_export_directory(&mut self, automatic: bool, cx: &mut Context<Self>) {
        if self.open_directory_task.is_some() || self.export_task.is_some() {
            return;
        }
        let Some(id) = self.last_completed_export_id.clone() else {
            return;
        };
        let client = self.client.clone();
        self.open_directory_task = Some(cx.spawn(async move |weak, cx| {
            let res = client.open_export_directory(id).await;
            let _ = weak.update(cx, |this, cx| {
                this.open_directory_task = None;
                match res {
                    Err(err) => cx.emit(ExportViewEvent::ErrorMessage(err.to_string())),
                    Ok(_) if automatic => cx.emit(ExportViewEvent::Notice(
                        "导出已完成并在文件管理器中定位。".into(),
                    )),
                    Ok(_) => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_preview_row(
        &mut self,
        ix: usize,
        data: &ExportParsedPreview,
        doc_palette: &DesktopPalette,
        mono_family: SharedString,
        scale_factor: f32,
        preview_op: f32,
        preview_dy: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let total_rows = 1 + data.turns.len();
        let top_pad = space::GROUP;
        let bottom_pad = if ix + 1 == total_rows {
            space::GROUP
        } else {
            px(0.0)
        };

        let inner: gpui::AnyElement = if ix == 0 {
            div()
                .pb(space::SECTION)
                .border_b_1()
                .border_color(doc_palette.border_subtle)
                .flex()
                .flex_col()
                .gap(space::INLINE)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::INLINE)
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(doc_palette.text_secondary)
                                .child("CST Pilot"),
                        )
                        .children(self.preview_task.is_some().then(|| {
                            apply_scale(div(), scale::CAPTION)
                                .text_color(doc_palette.text_muted)
                                .child(cjk_inline_label("正在更新预览…"))
                        })),
                )
                .child(
                    apply_scale(div(), scale::TITLE)
                        .min_w_0()
                        .truncate()
                        .text_color(doc_palette.text_primary)
                        .child(cjk_inline_label(data.title.clone())),
                )
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .font_features(motion::tabular_nums_features())
                        .text_color(doc_palette.text_secondary)
                        .child(cjk_inline_label(format!(
                            "{} · 会话快照",
                            data.captured_at_display
                        ))),
                )
                .into_any_element()
        } else {
            let t_idx = ix - 1;
            let Some(turn) = data.turns.get(t_idx) else {
                return div().into_any_element();
            };
            let tool_results = &data.tool_results;
            let runbook_executions = &data.runbook_executions;
            let mut turn_box = div()
                .id(SharedString::from(format!("export-preview-turn-{t_idx}")))
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .gap(space::COMPONENT);

            if let Some(ref comp_entry) = turn.compaction {
                let comp_raw = extract_message_text(&comp_entry.raw);
                let comp_text = if comp_raw.trim().is_empty() {
                    "早期上下文已压缩并保留关键结论。".to_owned()
                } else {
                    comp_raw
                };
                turn_box = turn_box.child(render_export_summary_block(
                    IconName::CircleCheck,
                    doc_palette.status_success,
                    "上下文已压缩",
                    comp_entry.timestamp_ms,
                    &comp_text,
                    doc_palette,
                ));
            }

            if let Some(ref sum_entry) = turn.summary {
                let sum_raw = extract_message_text(&sum_entry.raw);
                let sum_text = if sum_raw.trim().is_empty() {
                    "已完成所选分支的上下文总结。".to_owned()
                } else {
                    sum_raw
                };
                turn_box = turn_box.child(render_export_summary_block(
                    IconName::GitBranch,
                    doc_palette.accent_ink,
                    "分支已总结",
                    sum_entry.timestamp_ms,
                    &sum_text,
                    doc_palette,
                ));
            }

            if let Some(ref u) = turn.user {
                let utext = extract_message_text(u.raw.get("message").unwrap_or(&u.raw));
                let uimgs = data.user_images.get(&t_idx);
                let has_text = !utext.trim().is_empty();
                let has_imgs = uimgs.is_some_and(|v| !v.is_empty());
                if has_text || has_imgs {
                    let mut bubble = div()
                        .max_w(px(560.0))
                        .px(space::SECTION)
                        .py(space::INLINE)
                        .rounded(radius::ROW)
                        .bg(doc_palette.bg_surface)
                        .flex()
                        .flex_col()
                        .gap(space::INLINE);
                    if let Some(imgs) = uimgs
                        && !imgs.is_empty()
                    {
                        let mut strip = div().flex().flex_wrap().gap(space::INLINE);
                        for img_arc in imgs {
                            strip = strip.child(
                                div()
                                    .w(px(120.0))
                                    .h(px(88.0))
                                    .rounded(radius::CONTROL)
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(doc_palette.border_subtle)
                                    .child(
                                        img(ImageSource::Image(Arc::clone(img_arc)))
                                            .size_full()
                                            .object_fit(ObjectFit::Cover),
                                    ),
                            );
                        }
                        bubble = bubble.child(strip);
                    }
                    if has_text {
                        bubble = bubble.child(
                            apply_scale(div(), scale::BODY)
                                .text_color(doc_palette.text_primary)
                                .child(SharedString::from(utext)),
                        );
                    }
                    turn_box = turn_box.child(div().w_full().flex().justify_end().child(bubble));
                }
            }

            if !turn.assistants.is_empty() {
                let split = split_turn(&turn.assistants);
                for (p_idx, part) in split.process.into_iter().enumerate() {
                    match part.part {
                        ConversationPart::Thinking(th) if !th.thinking.trim().is_empty() => {
                            turn_box = turn_box.child(
                                apply_scale(div(), scale::CAPTION)
                                    .p(space::COMPONENT)
                                    .rounded(radius::ROW)
                                    .bg(doc_palette.bg_surface)
                                    .text_color(doc_palette.text_secondary)
                                    .child(SharedString::from(th.thinking)),
                            );
                        }
                        ConversationPart::Image(_) => {
                            if let Some(img_arc) = data.assistant_images.get(&(t_idx, p_idx)) {
                                turn_box = turn_box.child(
                                    div()
                                        .max_w(px(480.0))
                                        .rounded(radius::ROW)
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(doc_palette.border_subtle)
                                        .child(
                                            img(ImageSource::Image(Arc::clone(img_arc)))
                                                .max_h(px(280.0))
                                                .object_fit(ObjectFit::Contain),
                                        ),
                                );
                            }
                        }
                        ConversationPart::Special { kind, call: tc } => {
                            let res_val = tool_results.for_special(kind, &part.entry_key, &tc.id);
                            let input = ToolCallInput {
                                id: tc.id.clone(),
                                name: tc.name.clone(),
                                arguments: tc.arguments.as_object().cloned().unwrap_or_default(),
                                execution: None,
                            };
                            let parsed = res_val.map(ToolResultInput::from_message_json);
                            if let Some(mut special) =
                                map_special_tool(&input, parsed.as_ref(), false)
                            {
                                if let cst_client::tool_presenter::SpecialToolView::Runbook {
                                    runbook_id,
                                    deprecated,
                                    deprecated_reason,
                                    ..
                                } = &mut special
                                    && let Some(reason_opt) = runbook_id
                                        .as_deref()
                                        .and_then(|rid| tool_results.deprecated_runbooks().get(rid))
                                {
                                    *deprecated = true;
                                    *deprecated_reason = reason_opt.clone();
                                }
                                let entry_id = part.entry_key.as_str();
                                let runbook_steps: Vec<
                                    crate::tools::runbook_card::RunbookStepUi<'_>,
                                > = if let cst_client::tool_presenter::SpecialToolView::Runbook {
                                    commands,
                                    step_policies,
                                    runbook_id,
                                    version,
                                    ..
                                } = &special
                                {
                                    let version_u64 = version.and_then(|v| u64::try_from(v).ok());
                                    (0..commands.len())
                                        .map(|idx| {
                                            let policy = step_policies.get(idx);
                                            let latest_exec = runbook_executions
                                                .iter()
                                                .filter(|ex| {
                                                    ex.step_index == idx
                                                        && ex.matches_card(
                                                            entry_id,
                                                            &tc.id,
                                                            runbook_id.as_deref(),
                                                            version_u64,
                                                        )
                                                })
                                                .max_by(|a, b| a.started_at.cmp(&b.started_at));
                                            let has_static_block = policy
                                                .and_then(|p| p.blocked_reason.as_deref())
                                                .is_some_and(|s| !s.is_empty());
                                            crate::tools::runbook_card::RunbookStepUi {
                                                policy,
                                                execution: latest_exec,
                                                confirming: false,
                                                pending: false,
                                                output_expanded: latest_exec.is_some()
                                                    || has_static_block,
                                                play_focus: None,
                                            }
                                        })
                                        .collect()
                                } else {
                                    Vec::new()
                                };
                                let cm_images = data
                                    .codemode_images
                                    .get(&tc.id)
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]);
                                turn_box = turn_box.child(render_special_tool_component(
                                    SpecialToolDispatchProps {
                                        session_id: &self.session_id,
                                        entry_id,
                                        call_id: &tc.id,
                                        view: &special,
                                        pending_bitlocker: None,
                                        secret_input: None,
                                        runbook_steps: &runbook_steps,
                                        codemode_images: cm_images,
                                        details_expanded: true,
                                        warning_hovered: false,
                                        transparency_enabled: false,
                                        scale_factor,
                                        running_light_allowed: false,
                                        started_at: None,
                                        animate_enter: false,
                                        export_mode: true,
                                        kbd_focus_style:
                                            cst_client::KeyboardFocusStyleDto::Brackets,
                                        scroll_handle: None,
                                    },
                                    self.client.clone(),
                                    mono_family.clone(),
                                    doc_palette,
                                    &|_| false,
                                    Rc::new(|_, _| {}),
                                    Rc::new(|_, _, _, _| {}),
                                    Rc::new(|_, _, _, _| {}),
                                    Rc::new(|_, _, _, _| {}),
                                    Rc::new(|_, _, _, _, _, _| {}),
                                    Rc::new(|_, _, _| {}),
                                    Rc::new(|_, _, _, _, _, _| {}),
                                    Rc::new(|_, _, _, _, _| {}),
                                    |_, _, _, _| {},
                                    |_, _| {},
                                    window,
                                    cx,
                                ));
                            }
                        }
                        ConversationPart::Tools(calls) => {
                            for tc in calls {
                                let res_val = tool_results.for_normal(&part.entry_key, &tc);
                                let input = ToolCallInput {
                                    id: tc.id.clone(),
                                    name: tc.name.clone(),
                                    arguments: tc
                                        .arguments
                                        .as_object()
                                        .cloned()
                                        .unwrap_or_default(),
                                    execution: None,
                                };
                                let parsed = res_val.map(ToolResultInput::from_message_json);
                                let card_view = parsed.as_ref().map(|p| map_tool(&input, p));
                                // Arguments came from the server's sanitized export snapshot.
                                turn_box = turn_box.child(render_normal_tool_card_with_args(
                                    &tc.id,
                                    &tc.name,
                                    Some(&tc.arguments),
                                    None,
                                    res_val.is_some(),
                                    parsed.as_ref().is_some_and(|p| p.is_error),
                                    false,
                                    false,
                                    None,
                                    card_view.as_ref(),
                                    true,
                                    false,
                                    mono_family.clone(),
                                    doc_palette,
                                    &|_| false,
                                    Rc::new(|_, _, _| {}),
                                    Rc::new(|_, _, _| {}),
                                    Rc::new(|_, _, _| {}),
                                    |_, _, _, _| {},
                                    window,
                                    cx,
                                ));
                            }
                        }
                        ConversationPart::Text(txt) if !txt.trim().is_empty() => {
                            let md_key =
                                format!("export-md-{}-t{t_idx}-p{p_idx}", self.preview_generation);
                            let md_state =
                                self.preview_markdown_store.sync_entry(&md_key, &txt, cx);
                            turn_box = turn_box.child(render_assistant_markdown_inert(
                                &md_state,
                                doc_palette,
                                build_markdown_style_inert(doc_palette),
                            ));
                        }
                        _ => {}
                    }
                }
                if !split.final_text.trim().is_empty() {
                    let md_key = format!("export-md-{}-t{t_idx}-final", self.preview_generation);
                    let md_state =
                        self.preview_markdown_store
                            .sync_entry(&md_key, &split.final_text, cx);
                    turn_box = turn_box.child(render_assistant_markdown_inert(
                        &md_state,
                        doc_palette,
                        build_markdown_style_inert(doc_palette),
                    ));
                }
                if let Some(ref err_pres) = split.assistant_error {
                    let mut err_col = div()
                        .id(SharedString::from(format!("export-preview-error-{t_idx}")))
                        .test_support()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::INLINE)
                        .child(
                            apply_scale(div(), scale::BODY)
                                .text_color(doc_palette.text_primary)
                                .child(SharedString::from(err_pres.headline.clone())),
                        );
                    if let Some(ref raw_detail) = err_pres.raw_detail {
                        err_col = err_col.child(
                            div()
                                .w_full()
                                .p(space::COMPONENT)
                                .rounded(radius::ROW)
                                .bg(doc_palette.bg_surface)
                                .border_1()
                                .border_color(doc_palette.border_subtle)
                                .font_family(mono_family.clone())
                                .text_size(scale::CAPTION.font_size)
                                .line_height(scale::CAPTION.line_height)
                                .text_color(doc_palette.text_secondary)
                                .child(SharedString::from(raw_detail.clone())),
                        );
                    }
                    turn_box = turn_box.child(err_col);
                }
                if split.was_aborted {
                    turn_box = turn_box.child(
                        apply_scale(div(), scale::UI)
                            .text_color(doc_palette.text_muted)
                            .child("已停止生成"),
                    );
                } else if split.was_steered {
                    turn_box = turn_box.child(
                        apply_scale(div(), scale::UI)
                            .text_color(doc_palette.text_muted)
                            .child("已转向新指令"),
                    );
                }
            }
            turn_box.into_any_element()
        };

        div()
            .w_full()
            .pt(top_pad)
            .pb(bottom_pad)
            .px(space::GROUP)
            .relative()
            .top(preview_dy)
            .opacity(preview_op)
            .child(div().w_full().max_w(px(760.0)).mx_auto().child(inner))
            .into_any_element()
    }

    fn render_readonly_preview(
        &mut self,
        mono_family: SharedString,
        ui_palette: &DesktopPalette,
        scale_factor: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let doc_palette = self.doc_theme.palette();
        let (preview_op, preview_dy) = self.preview_reveal.sample(window, cx);

        let viewport_el = if let Some(ref data) = self.preview_data {
            let data = Arc::clone(data);
            let ent = cx.entity();
            let list_el = gpui::list(self.preview_list_state.clone(), move |ix, window, cx| {
                ent.update(cx, |this, cx| {
                    this.render_preview_row(
                        ix,
                        &data,
                        &doc_palette,
                        mono_family.clone(),
                        scale_factor,
                        preview_op,
                        preview_dy,
                        window,
                        cx,
                    )
                })
            })
            .size_full();

            smooth_wheel_list(
                &self.preview_list_state,
                &self.preview_smooth_scroll,
                cx.reduce_motion(),
                div()
                    .id("export-preview-pane-egkn1")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .rounded(radius::ROW)
                    .border_1()
                    .border_color(ui_palette.border_hairline)
                    .bg(doc_palette.bg_workspace)
                    .shadow(ui_palette.craft_stack_shadows())
                    .overflow_hidden()
                    .child(list_el),
            )
            .into_any_element()
        } else {
            div()
                .id("export-preview-pane-egkn1")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .p(space::GROUP)
                .rounded(radius::ROW)
                .border_1()
                .border_color(ui_palette.border_hairline)
                .bg(doc_palette.bg_workspace)
                .shadow(ui_palette.craft_stack_shadows())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(doc_palette.text_muted)
                        .child(if self.preview_task.is_some() {
                            "正在加载导出预览…"
                        } else if self.preview_failed {
                            "导出预览加载失败，请重试"
                        } else {
                            "暂无可导出的消息内容"
                        }),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .gap(space::COMPONENT)
            .child(
                apply_scale(div(), scale::UI)
                    .text_color(ui_palette.text_secondary)
                    .child(cjk_inline_label("预览")),
            )
            .child(viewport_el)
    }
}

// Outer Option indicates completion; the completed response may omit its directory hint.
fn completed_export(job: &Value) -> Result<Option<(Option<String>, usize)>, String> {
    match job.get("status").and_then(Value::as_str) {
        Some("completed") => {
            let dir = job
                .get("directory")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let file_count = job
                .get("files")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(1)
                .max(1);
            Ok(Some((dir, file_count)))
        }
        Some("queued" | "rendering") => Ok(None),
        Some("failed") => Err(job
            .get("error")
            .and_then(|e| e.get("message").unwrap_or(e).as_str())
            .unwrap_or("导出任务生成失败。")
            .to_owned()),
        _ => Err("导出任务状态无效。".into()),
    }
}

impl Render for ExportView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let mono_family = theme_global.mono_font_family;
        let scale_factor = window.scale_factor();

        // Top full-width `44px` header `hesLq`: `pl(24px) pr(16px) border_b_1`, `export-back-btn` + `24px` gap + `"导出会话"`
        let top_header = div()
            .id("export-subpage-header-heslq")
            .test_support()
            .w_full()
            .h(height::HEADER)
            .flex_shrink_0()
            .pl(space::GROUP)
            .pr(space::SECTION)
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .gap(space::GROUP)
            .child(
                apply_scale(div(), scale::UI)
                    .id("export-back-btn")
                    .test_support()
                    .a11y_button("export-back-btn", "返回对话")
                    .h(height::COMPACT)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .text_color(palette.text_secondary)
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(ExportViewEvent::BackToChat);
                    }))
                    .child(
                        Icon::new(IconName::ArrowLeft)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("返回对话")),
            )
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("导出会话")),
            );

        let kbd_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
        let kbd_spec = self.current_kbd_spec();
        let tracker = self.bounds_tracker.clone();
        tracker.clear();
        let t_open = tracker.clone();
        let t_png = tracker.clone();
        let t_preset_low = tracker.clone();
        let t_light = tracker.clone();
        let t_think = tracker.clone();
        let t_tools = tracker.clone();
        let t_save = tracker.clone();

        // Left `264px` options column `ER02w` (no gray `bg_surface`, no right border)
        let saved_section_opt = self.last_completed_export_id.as_ref().map(|_| {
            let dir_hint = self.last_completed_dir.clone();
            div()
                .w_full()
                .pt(space::SECTION)
                .border_t_1()
                .border_color(palette.border_subtle)
                .flex()
                .flex_col()
                .items_start()
                .gap(space::COMPONENT)
                .child(
                    apply_scale(div(), scale::BODY_MEDIUM)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label(format!(
                            "已保存 {} 个文件",
                            self.last_completed_file_count
                        ))),
                )
                .children(dir_hint.map(|d| {
                    apply_scale(div(), scale::CAPTION)
                        .w_full()
                        .truncate()
                        .text_color(palette.text_muted)
                        .child(SharedString::from(d))
                }))
                .child(
                    apply_scale(div(), scale::UI)
                        .id("export-open-dir-btn")
                        .test_support()
                        .a11y_button("export-open-dir-btn", "打开保存目录")
                        .h(height::CONTROL)
                        .px(space::COMPONENT)
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_workspace)
                        .text_color(palette.text_primary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(space::INLINE)
                        .hover(|s| s.bg(palette.bg_surface))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.focus_idx = this.focus_idx_of(ExportFocusRow::Open);
                            this.keyboard_active = false;
                            this.focus_handle.focus(window, cx);
                            this.open_export_directory(false, cx);
                        }))
                        .child(
                            Icon::new(IconName::FolderOpen)
                                .size(px(16.0))
                                .text_color(palette.text_secondary),
                        )
                        .child(cjk_inline_label("打开保存目录"))
                        .on_prepaint(move |bounds, _, _| t_open.set(SLOT_BTN_OPEN, bounds)),
                )
        });

        let active_row = self.active_focus_row();
        let fmt_kbd_hint = self.keyboard_active && active_row == Some(ExportFocusRow::Format);
        let preset_kbd_hint = self.keyboard_active && active_row == Some(ExportFocusRow::Preset);
        let theme_kbd_hint = self.keyboard_active && active_row == Some(ExportFocusRow::Theme);
        let current_preset = self.displayed_preset();
        let is_jpeg = self.format == ExportFormatChoice::Jpeg;
        let entity_for_preset = cx.entity().clone();
        let entity_for_fmt = cx.entity().clone();
        let entity_for_theme = cx.entity().clone();
        let kbd_overlay = render_gliding_control_indicator(
            "export-options",
            kbd_style,
            kbd_spec,
            tracker,
            &palette,
            window,
            cx,
        );

        let quality_section_opt = motion::animated_collapse_with_exit(
            "export-image-quality-collapse",
            self.format.is_image(),
            window,
            cx,
            move |interactive, window, cx| {
                let quality_items = [
                    ExportSegmentItem {
                        id: "export-preset-low-btn",
                        label: "低",
                        a11y_label: "低",
                        slot: SLOT_PRESET_LOW,
                        disabled: false,
                        value: cst_image::CompressionPreset::Low,
                    },
                    ExportSegmentItem {
                        id: "export-preset-medium-btn",
                        label: "中",
                        a11y_label: "中",
                        slot: SLOT_PRESET_MEDIUM,
                        disabled: false,
                        value: cst_image::CompressionPreset::Medium,
                    },
                    ExportSegmentItem {
                        id: "export-preset-high-btn",
                        label: "高",
                        a11y_label: "高",
                        slot: SLOT_PRESET_HIGH,
                        disabled: false,
                        value: cst_image::CompressionPreset::High,
                    },
                    ExportSegmentItem {
                        id: "export-preset-lossless-btn",
                        label: "无损",
                        a11y_label: if is_jpeg {
                            "无损（JPEG 不支持）"
                        } else {
                            "无损"
                        },
                        slot: SLOT_PRESET_LOSSLESS,
                        disabled: is_jpeg,
                        value: cst_image::CompressionPreset::Lossless,
                    },
                ];
                let selected_idx = quality_items
                    .iter()
                    .position(|item| current_preset == Some(item.value))
                    .unwrap_or(1);
                let ent = entity_for_preset.clone();
                let seg_el = render_export_recessed_segmented(
                    Some("export-quality-segmented"),
                    "export-quality",
                    &quality_items,
                    selected_idx,
                    interactive,
                    &palette,
                    t_preset_low,
                    move |tier, window, cx| {
                        ent.update(cx, |this, cx| {
                            this.user_override_preset = Some(tier);
                            this.focus_idx = this.focus_idx_of(ExportFocusRow::Preset);
                            this.keyboard_active = false;
                            this.focus_handle.focus(window, cx);
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                );

                div()
                    .flex()
                    .flex_col()
                    .gap(space::TIGHT)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label("图像质量")),
                            )
                            .children(preset_kbd_hint.then(|| {
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_muted)
                                    .child(cjk_inline_label("← → 切换"))
                            })),
                    )
                    .child(seg_el)
                    .into_any_element()
            },
        );

        let format_items = [
            ExportSegmentItem {
                id: "export-format-png-btn",
                label: ExportFormatChoice::Png.label(),
                a11y_label: ExportFormatChoice::Png.label(),
                slot: SLOT_FMT_PNG,
                disabled: false,
                value: ExportFormatChoice::Png,
            },
            ExportSegmentItem {
                id: "export-format-webp-btn",
                label: ExportFormatChoice::Webp.label(),
                a11y_label: ExportFormatChoice::Webp.label(),
                slot: SLOT_FMT_WEBP,
                disabled: false,
                value: ExportFormatChoice::Webp,
            },
            ExportSegmentItem {
                id: "export-format-jpeg-btn",
                label: ExportFormatChoice::Jpeg.label(),
                a11y_label: ExportFormatChoice::Jpeg.label(),
                slot: SLOT_FMT_JPEG,
                disabled: false,
                value: ExportFormatChoice::Jpeg,
            },
            ExportSegmentItem {
                id: "export-format-html-btn",
                label: ExportFormatChoice::Html.label(),
                a11y_label: ExportFormatChoice::Html.label(),
                slot: SLOT_FMT_HTML,
                disabled: false,
                value: ExportFormatChoice::Html,
            },
        ];
        let format_idx = format_items
            .iter()
            .position(|item| self.format == item.value)
            .unwrap_or(0);
        let format_segmented = render_export_recessed_segmented(
            None,
            "export-format",
            &format_items,
            format_idx,
            true,
            &palette,
            t_png,
            move |fmt, window, cx| {
                entity_for_fmt.update(cx, |this, cx| {
                    this.focus_idx = 0;
                    this.keyboard_active = false;
                    this.focus_handle.focus(window, cx);
                    this.format = fmt;
                    this.reload_preview(cx);
                });
            },
            window,
            cx,
        );

        let theme_items = [
            ExportSegmentItem {
                id: "export-theme-light-btn",
                label: "日间",
                a11y_label: "日间",
                slot: SLOT_THEME_LIGHT,
                disabled: false,
                value: ExportDocTheme::Light,
            },
            ExportSegmentItem {
                id: "export-theme-dark-btn",
                label: "夜间",
                a11y_label: "夜间",
                slot: SLOT_THEME_DARK,
                disabled: false,
                value: ExportDocTheme::Dark,
            },
        ];
        let theme_idx = theme_items
            .iter()
            .position(|item| self.doc_theme == item.value)
            .unwrap_or(0);
        let theme_segmented = render_export_recessed_segmented(
            None,
            "export-theme",
            &theme_items,
            theme_idx,
            true,
            &palette,
            t_light,
            move |theme, window, cx| {
                entity_for_theme.update(cx, |this, cx| {
                    this.focus_idx = this.focus_idx_of(ExportFocusRow::Theme);
                    this.keyboard_active = false;
                    this.focus_handle.focus(window, cx);
                    this.doc_theme = theme;
                    this.reload_preview(cx);
                });
            },
            window,
            cx,
        );

        let left_options = div()
            .id("export-options-pane-er02w")
            .test_support()
            .relative()
            .w(px(264.0))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(space::GROUP)
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("导出选项")),
            )
            // Format selector (`PNG / WebP / JPEG / HTML`)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::TIGHT)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label("格式")),
                            )
                            .children(fmt_kbd_hint.then(|| {
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_muted)
                                    .child(cjk_inline_label("← → 切换"))
                            })),
                    )
                    .child(format_segmented),
            )
            // 图像质量四档分段（低 / 中 / 高 / 无损），HTML 格式下平滑隐藏
            .children(quality_section_opt)
            // Document theme selector (`日间 / 夜间`)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::TIGHT)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label("文档主题")),
                            )
                            .children(theme_kbd_hint.then(|| {
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_muted)
                                    .child(cjk_inline_label("← → 切换"))
                            })),
                    )
                    .child(theme_segmented),
            )
            // Include checkboxes (`ScJjE`: `12px` gap, `24px` rows `Qwhwo`/`zkzeE`)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::COMPONENT)
                    .child(export_check_row(
                        "export-include-thinking-chk",
                        "包含思考过程",
                        self.include_thinking,
                        &palette,
                        SLOT_CHK_THINK,
                        t_think,
                        cx.listener(|this, _, window, cx| {
                            this.focus_idx = this.focus_idx_of(ExportFocusRow::Thinking);
                            this.keyboard_active = false;
                            this.focus_handle.focus(window, cx);
                            this.include_thinking = !this.include_thinking;
                            this.reload_preview(cx);
                        }),
                        window,
                        cx,
                    ))
                    .child(export_check_row(
                        "export-include-tools-chk",
                        "包含工具调用结果",
                        self.include_tools,
                        &palette,
                        SLOT_CHK_TOOLS,
                        t_tools,
                        cx.listener(|this, _, window, cx| {
                            this.focus_idx = this.focus_idx_of(ExportFocusRow::Tools);
                            this.keyboard_active = false;
                            this.focus_handle.focus(window, cx);
                            this.include_tools = !this.include_tools;
                            this.reload_preview(cx);
                        }),
                        window,
                        cx,
                    )),
            )
            // Primary action button (`ubHTF` / `Nezyr`: compact content width + icon) + inline failure alert `MGrO8` + saved area `LJ7Rq`
            .child({
                let is_busy = self.export_task.is_some();
                let is_failed = self.export_error.is_some();
                let btn_label = if is_busy {
                    "正在生成…"
                } else if is_failed {
                    "重新生成"
                } else {
                    "生成并保存"
                };
                let btn_icon = if is_busy {
                    motion::animated_spinner(
                        "export-generate-spinner",
                        px(16.0),
                        palette.text_on_accent,
                        !cx.reduce_motion(),
                        window,
                        cx,
                    )
                } else if is_failed {
                    Icon::new(IconName::RefreshCw)
                        .size(px(16.0))
                        .text_color(palette.text_on_accent)
                        .into_any_element()
                } else {
                    Icon::new(IconName::Download)
                        .size(px(16.0))
                        .text_color(palette.text_on_accent)
                        .into_any_element()
                };
                let inline_err_opt = self.export_error.as_ref().map(|err_msg| {
                    let formatted = if err_msg.starts_with("导出失败") {
                        err_msg.clone()
                    } else {
                        format!("导出失败：{err_msg}")
                    };
                    div()
                        .id("export-inline-error-mgro8")
                        .test_support()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(space::INLINE)
                        .child(
                            div().pt(px(2.0)).flex_shrink_0().child(
                                Icon::new(IconName::CircleAlert)
                                    .size(px(14.0))
                                    .text_color(palette.status_danger),
                            ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(scale::CAPTION.font_size)
                                .line_height(px(17.0))
                                .text_color(palette.status_danger)
                                .child(SharedString::from(formatted)),
                        )
                });
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("export-generate-save-btn")
                            .test_support()
                            .a11y_button("export-save-btn", btn_label)
                            .h(height::CONTROL)
                            .px(space::SECTION)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(space::INLINE)
                            .hover(|s| s.bg(palette.accent_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.focus_idx = this.focus_idx_of(ExportFocusRow::Save);
                                this.keyboard_active = false;
                                this.focus_handle.focus(window, cx);
                                this.start_generate_and_save(cx);
                            }))
                            .child(btn_icon)
                            .child(cjk_inline_label(btn_label))
                            .on_prepaint(move |bounds, _, _| t_save.set(SLOT_BTN_SAVE, bounds)),
                    )
                    .children(inline_err_opt)
                    .children(saved_section_opt)
            })
            .child(kbd_overlay);

        let right_preview =
            self.render_readonly_preview(mono_family, &palette, scale_factor, window, cx);

        div()
            .id("export-view-ntay1")
            .test_support()
            .a11y_region("export-view", "导出会话")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .size_full()
            .flex()
            .flex_col()
            .child(top_header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p(space::GROUP)
                    .gap(space::GROUP)
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .child(left_options)
                    .child(right_preview),
            )
    }
}

fn render_export_summary_block(
    icon: IconName,
    icon_color: Hsla,
    heading: &'static str,
    timestamp_ms: u64,
    summary_text: &str,
    doc_palette: &DesktopPalette,
) -> gpui::AnyElement {
    let ts_label = (timestamp_ms > 0)
        .then(|| {
            DateTime::from_timestamp_millis(timestamp_ms as i64)
                .map(|dt| dt.with_timezone(&Local).format("%H:%M").to_string())
        })
        .flatten();
    let header = apply_scale(div(), scale::UI)
        .w_full()
        .h(height::COMPACT)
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
                .child(Icon::new(icon).size(px(16.0)).text_color(icon_color))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(doc_palette.text_secondary)
                        .child(cjk_inline_label(heading)),
                ),
        )
        .children(ts_label.map(|hhmm| {
            apply_scale(div(), scale::CAPTION)
                .font_features(motion::tabular_nums_features())
                .text_color(doc_palette.text_muted)
                .flex_shrink_0()
                .child(SharedString::from(hhmm))
        }));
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
                .bg(doc_palette.border_subtle),
        );
    let body = div()
        .w_full()
        .flex()
        .gap(space::INLINE)
        .child(guide_rail)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(space::MICRO)
                .pb(space::MICRO)
                .child(
                    div()
                        .w_full()
                        .p(space::COMPONENT)
                        .rounded(radius::CONTROL)
                        .bg(doc_palette.bg_surface)
                        .text_size(scale::CAPTION.font_size)
                        .line_height(px(18.0))
                        .text_color(doc_palette.text_secondary)
                        .child(SharedString::from(summary_text.to_owned())),
                ),
        );
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(header)
        .child(body)
        .into_any_element()
}

#[derive(Clone)]
struct ExportSegmentItem<T: Copy + 'static> {
    id: &'static str,
    label: &'static str,
    a11y_label: &'static str,
    slot: usize,
    disabled: bool,
    value: T,
}

#[derive(Clone, Default)]
struct ExportSegBoundsCache {
    container_left: f32,
    items: Vec<(f32, f32)>,
}

/// Recessed Segmented Control (`h=32px, r=8px, pad=4px`, thumb `h=24px, r=4px`, dark thumb `bg_elevated #313140`).
#[allow(clippy::too_many_arguments)]
fn render_export_recessed_segmented<T: Copy + 'static>(
    track_id: Option<&'static str>,
    anim_prefix: &'static str,
    items: &[ExportSegmentItem<T>],
    selected_idx: usize,
    interactive: bool,
    palette: &DesktopPalette,
    tracker: KbdBoundsTracker<14>,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let on_select = Rc::new(on_select);
    let cache = window.use_keyed_state(
        SharedString::from(format!("export-seg-bounds-{anim_prefix}")),
        cx,
        |_, _| {
            Rc::new(RefCell::new(ExportSegBoundsCache {
                container_left: 0.0,
                items: vec![(0.0, 0.0); items.len()],
            }))
        },
    );
    let cache_rc = cache.read(cx).clone();
    let snap = cache_rc.borrow().clone();
    let (raw_left, raw_w) = snap.items.get(selected_idx).copied().unwrap_or((0.0, 0.0));
    let has_measured = raw_w > 1.0;

    let pill_x = if has_measured {
        motion::snap_device_px(
            transition(
                SharedString::from(format!("export-seg-pill-x-{anim_prefix}")),
                (raw_left - snap.container_left).max(0.0),
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            window.scale_factor(),
        )
    } else {
        0.0
    };
    let pill_w = if has_measured {
        motion::snap_device_px(
            transition(
                SharedString::from(format!("export-seg-pill-w-{anim_prefix}")),
                raw_w,
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            window.scale_factor(),
        )
    } else {
        0.0
    };

    let cache_container = Rc::clone(&cache_rc);
    let track_elem_id = SharedString::from(track_id.unwrap_or(anim_prefix));
    let mut track = div()
        .id(track_elem_id)
        .relative()
        .w_full()
        .h(height::CONTROL)
        .p(space::TIGHT)
        .rounded(radius::ROW)
        .bg(palette.bg_track_recess)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .gap(space::MICRO)
        .on_prepaint(move |bounds: Bounds<Pixels>, window, _| {
            let left = f32::from(bounds.origin.x);
            let mut c = cache_container.borrow_mut();
            if (c.container_left - left).abs() > 0.5 {
                c.container_left = left;
                window.refresh();
            }
        });

    if has_measured && pill_w > 1.0 {
        track = track.child(
            div()
                .absolute()
                .top(space::TIGHT)
                .left(px(pill_x))
                .w(px(pill_w))
                .h(height::INLINE)
                .rounded(radius::CONTROL)
                .bg(palette.bg_elevated)
                .border_1()
                .border_color(palette.border_subtle)
                .shadow(palette.craft_lift_shadows()),
        );
    }

    for (idx, item) in items.iter().enumerate() {
        let active = idx == selected_idx;
        let disabled = item.disabled;
        let val = item.value;
        let slot = item.slot;
        let cb = Rc::clone(&on_select);
        let tr_item = tracker.clone();
        let cache_item = Rc::clone(&cache_rc);
        let mut btn = apply_scale(div(), scale::CAPTION_MEDIUM)
            .id(item.id)
            .test_support()
            .a11y_tab(item.id, item.a11y_label, active)
            .relative()
            .flex_1()
            .h(height::INLINE)
            .px(space::TIGHT)
            .rounded(radius::CONTROL)
            .bg(if active && !has_measured {
                palette.bg_elevated
            } else {
                gpui::transparent_black()
            })
            .text_color(if disabled {
                palette.text_muted
            } else if active {
                palette.text_primary
            } else {
                palette.text_secondary
            })
            .flex()
            .items_center()
            .justify_center()
            .child(cjk_inline_label(item.label))
            .on_prepaint(move |bounds: Bounds<Pixels>, window, _| {
                if interactive {
                    tr_item.set(slot, bounds);
                }
                let left = f32::from(bounds.origin.x);
                let width = f32::from(bounds.size.width);
                let mut c = cache_item.borrow_mut();
                let changed = c
                    .items
                    .get(idx)
                    .is_none_or(|&(l, w)| (l - left).abs() > 0.5 || (w - width).abs() > 0.5);
                if changed {
                    if idx >= c.items.len() {
                        c.items.resize(idx + 1, (0.0, 0.0));
                    }
                    c.items[idx] = (left, width);
                    window.refresh();
                }
            });
        if disabled {
            btn = btn.opacity(0.45);
        } else if interactive {
            if !active {
                let hover_fg = palette.text_primary;
                btn = btn.hover(move |s| s.text_color(hover_fg));
            }
            btn = btn.on_click(move |_, window, cx| {
                cb(val, window, cx);
            });
        }
        track = track.child(btn);
    }

    track.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn export_check_row<F>(
    id: &'static str,
    label: &'static str,
    checked: bool,
    palette: &DesktopPalette,
    slot: usize,
    tracker: KbdBoundsTracker<14>,
    on_click: F,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> impl IntoElement
where
    F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
{
    let chk_mark =
        motion::animated_checkbox_mark(id, checked, px(12.0), palette.text_on_accent, window, cx);
    let (chk_bg, chk_border) =
        motion::animated_checkbox_colors(format!("{id}-box"), checked, false, palette, window, cx);
    apply_scale(div(), scale::UI)
        .id(id)
        .test_support()
        .a11y_checkbox(id, label, checked)
        .h(height::INLINE)
        .pl(space::INLINE)
        .pr(space::TIGHT)
        .rounded(radius::CONTROL)
        .flex()
        .items_center()
        .gap(space::INLINE)
        .on_click(on_click)
        .child(
            div()
                .w(px(16.0))
                .h(px(16.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(chk_border)
                .bg(chk_bg)
                .flex()
                .items_center()
                .justify_center()
                .children(chk_mark),
        )
        .child(
            div()
                .text_color(palette.text_primary)
                .child(cjk_inline_label(label)),
        )
        .on_prepaint(move |bounds, _, _| tracker.set(slot, bounds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn completed_export_reads_multi_file_count() {
        let multi = json!({
            "status": "completed",
            "directory": "E:\\tmp\\exports",
            "files": [
                { "name": "page-1.png" },
                { "name": "page-2.png" },
                { "name": "page-3.png" }
            ]
        });
        assert_eq!(
            completed_export(&multi).unwrap(),
            Some((Some("E:\\tmp\\exports".to_owned()), 3))
        );

        let fallback = json!({ "status": "completed", "directory": "E:\\tmp\\exports" });
        assert_eq!(
            completed_export(&fallback).unwrap(),
            Some((Some("E:\\tmp\\exports".to_owned()), 1))
        );
    }

    #[test]
    fn export_preview_parses_images_codemode_images_and_branch_summary() {
        // 1x1 transparent PNG in base64
        const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let snap = json!({
            "title": "导出测试",
            "entries": [
                {
                    "id": "sum-1",
                    "type": "branchSummary",
                    "message": { "role": "branchSummary", "content": "前半段结论" }
                },
                {
                    "id": "u-1",
                    "message": {
                        "role": "user",
                        "content": [
                            { "type": "text", "text": "看图" },
                            { "type": "image", "mimeType": "image/png", "data": TINY_PNG }
                        ]
                    }
                },
                {
                    "id": "a-1",
                    "message": {
                        "role": "assistant",
                        "content": [
                            { "type": "image", "mimeType": "image/png", "data": TINY_PNG },
                            { "type": "toolCall", "id": "cm-1", "name": "codemode", "arguments": { "code": "return 1;" } }
                        ]
                    }
                },
                {
                    "id": "r-1",
                    "message": {
                        "role": "toolResult",
                        "toolCallId": "cm-1",
                        "toolName": "codemode",
                        "content": [
                            { "type": "text", "text": "ok" },
                            { "type": "image", "mimeType": "image/png", "data": TINY_PNG }
                        ],
                        "details": { "calls": [{ "id": "c1", "name": "read", "status": "ok", "imageIndices": [0] }] }
                    }
                }
            ]
        });
        let parsed = ExportParsedPreview::from_snapshot(&snap).expect("parsed preview");
        assert_eq!(parsed.turns.len(), 2);
        assert!(parsed.turns[0].summary.is_some());
        assert_eq!(parsed.user_images.get(&1).map(Vec::len), Some(1));
        assert_eq!(parsed.assistant_images.len(), 1);
        assert_eq!(parsed.codemode_images.get("cm-1").map(Vec::len), Some(1));
    }
}
