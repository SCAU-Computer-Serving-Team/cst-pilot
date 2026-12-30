use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use cst_client::queue::ParsedQueueSnapshot;
use cst_client::tool_presenter::RunbookDeliveryView;
use cst_client::{
    ClientSnapshot, ComposerDraft, DEFAULT_TUI_FONT_SIZE, InlineToken, MAX_TUI_FONT_SIZE,
    MIN_TUI_FONT_SIZE, OutboxItem, OutboxItemState, SessionViewSnapshot, ThemeModeDto,
};
use ratatui::Terminal;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use zeroize::Zeroizing;

use crate::backend::MemoryBackend;
use crate::branding::{
    BRANDING_FREEZE_AT_SECS, BrandingArtRow, BrandingHeaderInput, truncate_to_width_ellipsis,
};
use crate::commands::{
    ALL_THINKING_LEVELS, ContextReadout, FontCommandArg, ParsedSlashCommand, TuiPopup,
    build_context_readout, build_help_text, filter_slash_commands, parse_slash_command,
};
use crate::conversation::{
    ConvLine, ConversationBuildInput, PendingBitlockerInfo, PendingUserEcho, ScrollAnchor,
    build_with_cache,
};
use cst_client::bitlocker::{BitLockerRequestKind, pending_bitlocker_requests};

use crate::editor::{
    EditorInlinePrefixSpan, EditorPrefixKind, MAX_BITLOCKER_PASSWORD_BYTES, TuiEditor,
    TuiSecretBuffer, WrappedEditorLine,
};
use crate::layout_cache::BlockLayoutCache;
use crate::markdown::wrap_plain_text;
use crate::selection::{
    CellSelection, HitAction, HitRegion, QueueOperation, strip_tui_chrome_glyphs_verbatim,
    strip_tui_chrome_prefixes,
};
use crate::status_bar::{StatusBarData, StatusCapacityMeta, render_status_bar_with_meta};
use crate::theme::{ResolvedTuiTheme, Rgb, TuiPalette};
use crate::tree::{TreeKeyOutcome, TreeModalState, TuiTreeFilter, TuiTreePanel};

pub const MIN_TUI_COLS: u16 = 20;
pub const MIN_TUI_ROWS: u16 = 8;
const COPIED_FEEDBACK_DURATION: std::time::Duration = std::time::Duration::from_millis(1600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiScrollMode {
    FollowBottom,
    Pinned(ScrollAnchor),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiKey {
    Char(char),
    Enter,
    ShiftEnter,
    CtrlEnter,
    CtrlUp,
    CtrlDown,
    AltQ,
    AltUp,
    AltDown,
    Tab,
    ShiftTab,
    Backspace,
    Delete,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    CtrlA,
    CtrlC,
    CtrlShiftC,
    CtrlX,
    CtrlV,
    CtrlW,
    CtrlU,
    CtrlK,
    CtrlBackspace,
    CtrlDelete,
    CtrlHome,
    CtrlEnd,
    CtrlLeft,
    CtrlRight,
    BrowseAction { reverse: bool },
    FontIncrease,
    FontDecrease,
    FontReset,
}

/// Per-row outer box border metadata for scrolling conversation cards (e.g. `runbook`, `/context`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardBorderRow {
    pub left_col: u16,
    pub right_col: u16,
    pub color: Rgb,
    /// Optional interior fill overriding default `$bg-special` (e.g. `$bg-shell` for `FJvL8`).
    pub fill: Option<Rgb>,
    /// Corner radius in logical px (`0` for sharp cards, `8` for `FJvL8` `/context` card).
    pub corner_radius_px: u8,
    pub top: bool,
    pub bottom: bool,
}

/// One proportional color slice inside the `/context` 8-segment capacity bar (`FJvL8 > nKRmy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContextBarPaintSeg {
    pub color: Rgb,
    pub weight: u64,
}

/// Native GPU geometry hint for painting the `10px`-tall 8-segment `/context` bar with `1px` gaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBarMeta {
    pub start_col: u16,
    pub end_col: u16,
    pub count: u8,
    pub segments: [ContextBarPaintSeg; 8],
}

/// Per-row visual metadata emitted alongside the Ratatui cell grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowRenderMeta {
    pub heading_level: Option<u8>,
    pub table_header: bool,
    pub compact_text: bool,
    pub caption_text: bool,
    pub compact_text_from_col: Option<u16>,
    pub compact_spacer: bool,
    pub quote_rail_col: Option<u16>,
    pub guide_rail_col: Option<u16>,
    pub bottom_rule: Option<(u16, u16, Rgb)>,
    /// Optional upward pixel lift for `bottom_rule` (e.g. `10px` top padding above `r5xMNz`
    /// footer rows when `/tree` is active, `T-33`).
    pub bottom_rule_inset_px: u8,
    pub active_tab_underline: Option<(u16, u16, Rgb)>,
    pub tree_dot: Option<(u16, Rgb)>,
    pub card_border: Option<CardBorderRow>,
    pub context_bar: Option<ContextBarMeta>,
    pub branding_art: Option<BrandingArtRow>,
    pub status_capacity: Option<StatusCapacityMeta>,
}

/// Unified Level 2 BitLocker modal state rendered over the TUI frosted scrim (`IoYJe > oJKiY`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiBitlockerModal {
    Password {
        request_id: String,
        drive: String,
        recovery_key_id: Option<String>,
        masked_display: String,
        error_message: Option<String>,
    },
    Confirm {
        request_id: String,
        kind: BitLockerRequestKind,
        volumes: Vec<String>,
        prompt: String,
        /// `0` = primary confirm action, `1` = cancel action.
        selected: usize,
    },
}

/// Physical 1px border rectangle around logical grid regions (e.g. composer/queue dock).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayBoxRect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub border_color: Rgb,
    pub divider_y: Option<u16>,
    pub divider_color: Option<Rgb>,
}

/// One conversation line positioned in continuous visual half-row units (`1` = compact spacer,
/// `2` = normal line) relative to `conv_rect.y`, rendered cleanly without any overlay badge
/// baked into its cells.
#[derive(Debug, Clone)]
pub struct ConvVisibleRow {
    pub line_idx: usize,
    /// Offset from `conv_rect.y` in half-row units (`2.0 == 1 * cell_h`). May be `< 0.0` for top
    /// partially clipped row.
    pub y_units_rel: f32,
    /// `1` for `compact_spacer` (`0.5 * cell_h`), `2` for normal line (`1.0 * cell_h`),
    /// `3` or `4` for vertically padded card rows (`1.5 * cell_h` / `2.0 * cell_h`).
    pub height_units: u8,
    pub meta: RowRenderMeta,
    pub buffer: Arc<Buffer>,
}

const MAX_CONV_ROW_RASTER_CACHE: usize = 384;

/// Bounded per-line rasterized `Buffer` cache for `conv_visible_rows`, eliminating per-frame
/// `Buffer::empty` + `Block::render` + `Paragraph::render` churn during 160Hz sub-row scrolling.
#[derive(Default)]
struct ConvRowRasterCache {
    width: u16,
    bg_rgb: Option<Rgb>,
    rows: HashMap<usize, Arc<Buffer>>,
    order: VecDeque<usize>,
}

impl ConvRowRasterCache {
    fn clear(&mut self) {
        self.rows.clear();
        self.order.clear();
    }

    fn sync_env(&mut self, width: u16, bg_rgb: Rgb) {
        if self.width != width || self.bg_rgb != Some(bg_rgb) {
            self.width = width;
            self.bg_rgb = Some(bg_rgb);
            self.clear();
        }
    }

    fn get(&self, line_idx: usize) -> Option<Arc<Buffer>> {
        self.rows.get(&line_idx).cloned()
    }

    fn insert(&mut self, line_idx: usize, buf: Arc<Buffer>) {
        if let Some(row) = self.rows.get_mut(&line_idx) {
            *row = buf;
            return;
        }
        while self.order.len() >= MAX_CONV_ROW_RASTER_CACHE {
            if let Some(oldest) = self.order.pop_front() {
                self.rows.remove(&oldest);
            }
        }
        self.order.push_back(line_idx);
        self.rows.insert(line_idx, buf);
    }
}

/// Fixed-position scroll-to-bottom badge rendered outside the scrolling conversation grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollToBottomBadge {
    pub below_lines: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConvLineSelection {
    anchor_line: usize,
    anchor_col: u16,
    focus_line: usize,
    focus_col: u16,
    dragging: bool,
}

impl ConvLineSelection {
    fn start(col: u16, line: usize) -> Self {
        Self {
            anchor_line: line,
            anchor_col: col,
            focus_line: line,
            focus_col: col,
            dragging: true,
        }
    }

    fn update(&mut self, col: u16, line: usize) {
        self.focus_col = col;
        self.focus_line = line;
    }

    fn finish(&mut self) {
        self.dragging = false;
    }

    fn is_empty(&self) -> bool {
        self.anchor_line == self.focus_line && self.anchor_col == self.focus_col
    }

    fn ordered(&self) -> ((usize, u16), (usize, u16)) {
        if (self.anchor_line, self.anchor_col) <= (self.focus_line, self.focus_col) {
            (
                (self.anchor_line, self.anchor_col),
                (self.focus_line, self.focus_col),
            )
        } else {
            (
                (self.focus_line, self.focus_col),
                (self.anchor_line, self.anchor_col),
            )
        }
    }

    fn contains(&self, col: u16, line: usize) -> bool {
        if self.is_empty() {
            return false;
        }
        let ((start_line, start_col), (end_line, end_col)) = self.ordered();
        if line < start_line || line > end_line {
            return false;
        }
        if start_line == end_line {
            return col >= start_col && col <= end_col;
        }
        if line == start_line {
            col >= start_col
        } else if line == end_line {
            col <= end_col
        } else {
            true
        }
    }
}

/// Cursor drawing style hint (`thin_bar = true` on empty placeholder; `false` on active text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CursorVisualHint {
    pub thin_bar: bool,
}

/// Host-executed actions emitted by `TuiEngine` on user interaction.
/// Password submissions are owned, single-use values and cannot be cloned or formatted.
pub enum TuiAction {
    SubmitDraft {
        steer: bool,
    },
    AbortSession(String),
    NewSession,
    SwitchSession(String),
    RenameSession {
        session_id: String,
        name: String,
    },
    CompactSession {
        session_id: String,
        instructions: Option<String>,
    },
    ForkSession {
        session_id: String,
    },
    SelectModel {
        provider: String,
        model_id: String,
    },
    SetThinkingLevel(String),
    LogoutProvider(String),
    LoadSessionTree {
        session_id: String,
    },
    NavigateTreeEntry {
        session_id: String,
        entry_id: String,
        summarize: bool,
        custom_instructions: Option<String>,
    },
    AbortTreeNavigate {
        session_id: String,
    },
    NavigateTree,
    NavigateExport,
    NavigateScopedModels,
    NavigateLogin(Option<String>),
    OpenPwshShell,
    OpenWeb,
    SwitchToGui,
    UpdateTheme(ThemeModeDto),
    UpdateFontSize(u16),
    ClearDraftImages,
    RequestFileCompletion {
        request_id: u64,
        session_id: Option<String>,
        query: String,
    },
    CopyToClipboard(String),
    ExportRunbook {
        entry_id: String,
        runbook_id: String,
    },
    OpenRunbook {
        entry_id: String,
        runbook_id: String,
    },
    SubmitBitlockerUnlock {
        target: SecretTarget,
        password: Zeroizing<[u8; MAX_BITLOCKER_PASSWORD_BYTES]>,
        password_len: usize,
    },
    ConfirmBitlockerDecrypt {
        request_id: String,
    },
    CancelBitlocker {
        request_id: String,
    },
    OutboxRetry {
        session_id: Option<String>,
        client_message_id: String,
    },
    OutboxEdit {
        session_id: Option<String>,
        client_message_id: String,
        expected_draft_revision: Option<u64>,
    },
    OutboxRemove {
        session_id: Option<String>,
        client_message_id: String,
    },
    QueueItem {
        session_id: String,
        id: String,
        version: u64,
        operation: QueueOperation,
    },
    ReorderQueue {
        session_id: String,
        version: u64,
        ordered_ids: Vec<String>,
    },
    RequestClipboardPaste,
    ShowNotice(String),
    ShowError(String),
    DraftMutated,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SecretTarget {
    pub session_id: String,
    pub tool_call_id: String,
    pub request_id: String,
}

impl SecretTarget {
    pub fn is_live(&self, snapshot: &ClientSnapshot) -> bool {
        let bitlocker = snapshot
            .loaded_sessions
            .get(&self.session_id)
            .and_then(|s| s.bitlocker.as_ref());
        pending_bitlocker_requests(bitlocker).any(|r| {
            r.request_id == self.request_id
                && r.tool_call_id == self.tool_call_id
                && r.kind == BitLockerRequestKind::Password
                && !r.is_expired()
        })
    }
}

/// External view inputs passed each frame from `cst-desktop/src/tui/`.
pub struct TuiRenderContext<'a> {
    pub snapshot: &'a ClientSnapshot,
    pub active_session: Option<&'a SessionViewSnapshot>,
    pub active_session_id: Option<&'a str>,
    pub draft: &'a ComposerDraft,
    pub outbox_items: &'a [OutboxItem],
    pub cwd: &'a str,
    pub resolved_theme: ResolvedTuiTheme,
    pub font_size: u16,
    pub animations_frozen: bool,
    pub focused: bool,
    pub cursor_blink_on: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ConvCacheKey {
    width: usize,
    theme: ResolvedTuiTheme,
    session_id: Option<String>,
    session_rev: u64,
    outbox_len: usize,
    outbox_fingerprint: u64,
    pending_echo: Option<PendingUserEcho>,
    exported_runbook_rev: u64,
    fold_rev: u64,
    local_rev: u64,
    active_copied_key: Option<String>,
    secret_len: usize,
    secret_focused: bool,
    branding_animated: bool,
    compacting: bool,
    model_label: String,
    thinking_label: String,
    cwd: String,
}

#[derive(Debug, Clone)]
struct PendingSentEcho {
    session_id: Option<String>,
    text: String,
    base_user_count: usize,
    accepted: bool,
    started_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BitlockerConfirmModalState {
    session_id: String,
    tool_call_id: String,
    request_id: String,
    selected: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PopupInputKind {
    Rename,
    Resume,
    Model,
    TreeSearch,
    TreeCustomSummary,
}

/// Pure Rust TUI engine owning the Ratatui `MemoryBackend`, editor, popups, scroll anchor,
/// BitLocker zeroizing buffer, and cached wrapped lines.
pub struct TuiEngine {
    terminal: Terminal<MemoryBackend>,
    logical_frame: Buffer,
    pub editor: TuiEditor,
    popup_input: TuiEditor,
    popup_input_kind: Option<PopupInputKind>,
    pub popup: Option<TuiPopup>,
    pub tree_panel: Option<TuiTreePanel>,
    tree_load_seq: u64,
    last_tree_rect: Option<Rect>,
    pub secret_buffer: Option<TuiSecretBuffer>,
    pub secret_focused: bool,
    pub pending_bitlocker: Option<PendingBitlockerInfo>,
    bitlocker_requests: Vec<PendingBitlockerInfo>,
    secret_target: Option<SecretTarget>,
    password_submissions: BTreeSet<SecretTarget>,
    bitlocker_confirm_modal: Option<BitlockerConfirmModalState>,
    dismissed_bitlocker_modals: BTreeSet<String>,
    rendered_session_id: Option<String>,
    pending_sent_echo: Option<PendingSentEcho>,
    pub scroll_mode: TuiScrollMode,
    scroll_top_line: usize,
    scroll_sub_row: f32,
    scroll_visual_units: f64,
    scroll_visual_explicit: bool,
    conv_line_offsets: Vec<usize>,
    conv_visible_rows: Vec<ConvVisibleRow>,
    conv_row_raster_cache: ConvRowRasterCache,
    scroll_to_bottom_badge: Option<ScrollToBottomBadge>,
    conv_overflow_buf: Arc<Buffer>,
    conv_overflow_meta: RowRenderMeta,
    conv_overflow_present: bool,
    last_conv_viewport_rows: usize,
    last_conv_rect: Rect,
    last_editor_rect: Rect,
    last_editor_inner: Rect,
    last_completion_rect: Rect,
    last_footer_rect: Rect,
    last_popup_rect: Option<Rect>,
    last_popup_input: Option<(Rect, usize)>,
    last_rendered_grid: (u16, u16),
    last_rendered_font_size: u16,
    last_editor_scroll: usize,
    last_editor_wrap_width: usize,
    last_editor_inline_prefix: String,
    last_branch_tip: Option<String>,
    pub selection: Option<CellSelection>,
    conv_selection: Option<ConvLineSelection>,
    expanded_folds: BTreeSet<String>,
    collapsed_active_folds: BTreeSet<String>,
    exported_runbooks: BTreeMap<String, RunbookDeliveryView>,
    exported_runbook_rev: u64,
    copied_feedback: Option<(String, Instant)>,
    fold_rev: u64,
    local_notices: Vec<String>,
    context_notice_readouts: BTreeMap<usize, ContextReadout>,
    local_rev: u64,
    branding_started_at: Instant,
    branding_scroll_frozen: bool,
    cached_conv_key: Option<ConvCacheKey>,
    cached_conv_lines: Vec<ConvLine>,
    block_layout_cache: BlockLayoutCache,
    hit_regions: Vec<HitRegion>,
    selected_queue_id: Option<String>,
    queue_view_start: usize,
    row_meta: Vec<RowRenderMeta>,
    left_rails: Vec<(u16, u16, Rgb)>,
    outer_boxes: Vec<OverlayBoxRect>,
    cursor_hint: CursorVisualHint,
    cursor_pos: Position,
    pressed_popup_item: Option<(usize, String)>,
    pending_fold_click: Option<(Position, HitAction)>,
    pending_conv_fold_click: Option<(u16, usize, HitAction)>,
    last_active_model: (String, String),
    last_active_thinking: String,
    focused_action: Option<HitAction>,
    cursor_visible: bool,
    pub local_state_rev: u64,
}

impl TuiEngine {
    pub fn new(cols: u16, rows: u16) -> Self {
        let backend = MemoryBackend::new(cols.max(MIN_TUI_COLS), rows.max(MIN_TUI_ROWS));
        let terminal = Terminal::new(backend).expect("in-memory terminal init");
        Self {
            terminal,
            logical_frame: Buffer::empty(Rect::new(
                0,
                0,
                cols.max(MIN_TUI_COLS),
                rows.max(MIN_TUI_ROWS),
            )),
            editor: TuiEditor::new(),
            popup_input: TuiEditor::new(),
            popup_input_kind: None,
            popup: None,
            tree_panel: None,
            tree_load_seq: 0,
            last_tree_rect: None,
            secret_buffer: None,
            secret_focused: false,
            pending_bitlocker: None,
            bitlocker_requests: Vec::new(),
            secret_target: None,
            password_submissions: BTreeSet::new(),
            bitlocker_confirm_modal: None,
            dismissed_bitlocker_modals: BTreeSet::new(),
            rendered_session_id: None,
            pending_sent_echo: None,
            scroll_mode: TuiScrollMode::FollowBottom,
            scroll_top_line: 0,
            scroll_sub_row: 0.0,
            scroll_visual_units: 0.0,
            scroll_visual_explicit: false,
            conv_line_offsets: vec![0],
            conv_visible_rows: Vec::new(),
            conv_row_raster_cache: ConvRowRasterCache::default(),
            scroll_to_bottom_badge: None,
            conv_overflow_buf: Arc::new(Buffer::empty(Rect::new(0, 0, cols.max(MIN_TUI_COLS), 1))),
            conv_overflow_meta: RowRenderMeta::default(),
            conv_overflow_present: false,
            last_conv_viewport_rows: 1,
            last_conv_rect: Rect::default(),
            last_editor_rect: Rect::default(),
            last_editor_inner: Rect::default(),
            last_completion_rect: Rect::default(),
            last_footer_rect: Rect::default(),
            last_popup_rect: None,
            last_popup_input: None,
            last_rendered_grid: (0, 0),
            last_rendered_font_size: 0,
            last_editor_scroll: 0,
            last_editor_wrap_width: 80,
            last_editor_inline_prefix: String::new(),
            last_branch_tip: None,
            selection: None,
            conv_selection: None,
            expanded_folds: BTreeSet::new(),
            collapsed_active_folds: BTreeSet::new(),
            exported_runbooks: BTreeMap::new(),
            exported_runbook_rev: 0,
            copied_feedback: None,
            fold_rev: 0,
            local_notices: Vec::new(),
            context_notice_readouts: BTreeMap::new(),
            local_rev: 0,
            branding_started_at: Instant::now(),
            branding_scroll_frozen: false,
            cached_conv_key: None,
            cached_conv_lines: Vec::new(),
            block_layout_cache: BlockLayoutCache::default(),
            hit_regions: Vec::new(),
            selected_queue_id: None,
            queue_view_start: 0,
            row_meta: Vec::new(),
            left_rails: Vec::new(),
            outer_boxes: Vec::new(),
            cursor_hint: CursorVisualHint::default(),
            cursor_pos: Position::new(0, 0),
            pressed_popup_item: None,
            pending_fold_click: None,
            pending_conv_fold_click: None,
            last_active_model: (String::new(), String::new()),
            last_active_thinking: String::new(),
            focused_action: None,
            cursor_visible: false,
            local_state_rev: 1,
        }
    }

    pub fn selected_queue_id(&self) -> Option<&str> {
        self.selected_queue_id.as_deref()
    }

    pub fn active_bitlocker_password_prompt(
        &self,
    ) -> Option<(&PendingBitlockerInfo, &TuiSecretBuffer)> {
        if !self.is_secret_input_active() {
            return None;
        }
        Some((
            self.pending_bitlocker.as_ref()?,
            self.secret_buffer.as_ref()?,
        ))
    }

    pub fn active_bitlocker_modal(&self) -> Option<TuiBitlockerModal> {
        if let Some((info, buf)) = self.active_bitlocker_password_prompt() {
            let drive = if info.drive.is_empty() {
                "目标卷".to_owned()
            } else {
                info.drive.clone()
            };
            return Some(TuiBitlockerModal::Password {
                request_id: info.request_id.clone(),
                drive,
                recovery_key_id: info.recovery_key_id.clone(),
                masked_display: buf.masked_display(),
                error_message: buf.error_message.clone(),
            });
        }
        let modal = self.bitlocker_confirm_modal.as_ref()?;
        let req = self.bitlocker_requests.iter().find(|r| {
            r.request_id == modal.request_id
                && r.tool_call_id == modal.tool_call_id
                && r.kind != BitLockerRequestKind::Password
                && !r.is_expired()
        })?;
        Some(TuiBitlockerModal::Confirm {
            request_id: req.request_id.clone(),
            kind: req.kind,
            volumes: req.volumes.clone(),
            prompt: req.prompt.clone(),
            selected: modal.selected.min(1),
        })
    }

    pub fn is_bitlocker_confirm_modal_active(&self) -> bool {
        self.bitlocker_confirm_modal.is_some()
    }

    pub fn is_bitlocker_modal_active(&self) -> bool {
        self.is_secret_input_active() || self.bitlocker_confirm_modal.is_some()
    }

    pub fn select_bitlocker_confirm_option(&mut self, index: usize) -> bool {
        let clamped = index.min(1);
        if let Some(ref mut modal) = self.bitlocker_confirm_modal
            && modal.selected != clamped
        {
            modal.selected = clamped;
            self.bump_local_rev();
            return true;
        }
        false
    }

    pub fn confirm_bitlocker_modal(&mut self) -> Vec<TuiAction> {
        let Some(modal) = self.bitlocker_confirm_modal.take() else {
            return Vec::new();
        };
        self.dismissed_bitlocker_modals
            .insert(modal.request_id.clone());
        self.bump_local_rev();
        vec![TuiAction::ConfirmBitlockerDecrypt {
            request_id: modal.request_id,
        }]
    }

    pub fn cancel_bitlocker_modal(&mut self) -> Vec<TuiAction> {
        if let Some(target) = self.secret_target.clone() {
            self.zeroize_secret_input();
            return vec![TuiAction::CancelBitlocker {
                request_id: target.request_id,
            }];
        }
        if let Some(modal) = self.bitlocker_confirm_modal.take() {
            self.dismissed_bitlocker_modals
                .insert(modal.request_id.clone());
            self.bump_local_rev();
            return vec![TuiAction::CancelBitlocker {
                request_id: modal.request_id,
            }];
        }
        Vec::new()
    }

    pub fn dismiss_bitlocker_modal(&mut self) -> bool {
        if self.is_secret_input_active() {
            self.zeroize_secret_input();
            return true;
        }
        if let Some(modal) = self.bitlocker_confirm_modal.take() {
            self.dismissed_bitlocker_modals.insert(modal.request_id);
            self.bump_local_rev();
            return true;
        }
        false
    }

    pub fn row_meta(&self, y: u16) -> RowRenderMeta {
        self.row_meta.get(y as usize).copied().unwrap_or_default()
    }

    pub fn left_rails(&self) -> &[(u16, u16, Rgb)] {
        &self.left_rails
    }

    pub fn outer_boxes(&self) -> &[OverlayBoxRect] {
        &self.outer_boxes
    }

    pub fn cursor_hint(&self) -> CursorVisualHint {
        self.cursor_hint
    }

    pub fn bump_local_rev(&mut self) {
        self.local_state_rev = self.local_state_rev.wrapping_add(1);
    }

    pub fn buffer(&self) -> &Buffer {
        &self.logical_frame
    }

    pub fn conv_rect(&self) -> Rect {
        self.last_conv_rect
    }

    pub fn editor_rect(&self) -> Rect {
        self.last_editor_rect
    }

    pub fn editor_inner_rect(&self) -> Rect {
        self.last_editor_inner
    }

    pub fn completion_rect(&self) -> Rect {
        self.last_completion_rect
    }

    pub fn footer_rect(&self) -> Rect {
        self.last_footer_rect
    }

    pub fn conv_visible_rows(&self) -> &[ConvVisibleRow] {
        &self.conv_visible_rows
    }

    pub fn scroll_to_bottom_badge(&self) -> Option<&ScrollToBottomBadge> {
        self.scroll_to_bottom_badge.as_ref()
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_mode = TuiScrollMode::FollowBottom;
        self.scroll_sub_row = 0.0;
        self.scroll_top_line = self.conv_max_top();
        self.scroll_visual_units = self.conv_max_top_units() as f64;
        self.scroll_visual_explicit = true;
        self.selection = None;
        self.conv_selection = None;
        self.bump_local_rev();
    }

    fn conv_total_units(&self) -> usize {
        self.conv_line_offsets.last().copied().unwrap_or(0)
    }

    fn conv_viewport_units(&self) -> usize {
        self.last_conv_viewport_rows.max(1) * 2
    }

    fn conv_max_top_units(&self) -> usize {
        self.conv_total_units()
            .saturating_sub(self.conv_viewport_units())
    }

    fn line_index_at_unit(&self, unit: usize) -> usize {
        if self.cached_conv_lines.is_empty() {
            return 0;
        }
        let pos = self.conv_line_offsets.partition_point(|&off| off <= unit);
        pos.saturating_sub(1)
            .min(self.cached_conv_lines.len().saturating_sub(1))
    }

    fn rebuild_conv_line_offsets(&mut self) {
        self.conv_line_offsets.clear();
        self.conv_line_offsets
            .reserve(self.cached_conv_lines.len() + 1);
        let mut acc = 0usize;
        self.conv_line_offsets.push(0);
        for cl in &self.cached_conv_lines {
            acc += usize::from(cl.height_units.max(1));
            self.conv_line_offsets.push(acc);
        }
    }

    pub fn conv_max_visual_top_rows(&self) -> f64 {
        (self.conv_max_top_units() as f64) * 0.5
    }

    pub fn scroll_visual_pos_rows(&self) -> f64 {
        let max_u = self.conv_max_top_units() as f64;
        match self.scroll_mode {
            TuiScrollMode::FollowBottom => max_u * 0.5,
            TuiScrollMode::Pinned(_) => self.scroll_visual_units.clamp(0.0, max_u) * 0.5,
        }
    }

    /// Sets the continuous visual scroll position in full-row units (`1.0 == 1 * cell_h`,
    /// where `compact_spacer` rows occupy `0.5` rows), guaranteeing uniform velocity and zero
    /// vertical jumps across compact spacer boundaries.
    pub fn set_scroll_visual_pos_rows(&mut self, target_rows: f64) {
        let max_u = self.conv_max_top_units();
        let max_uf = max_u as f64;
        let clamped_u = (target_rows * 2.0).clamp(0.0, max_uf);
        if (clamped_u - self.scroll_visual_units).abs() > 1e-3 {
            self.selection = None;
            self.conv_selection = None;
        }
        if clamped_u + 1e-4 < max_uf {
            self.branding_scroll_frozen = true;
        }
        if max_u == 0 || clamped_u >= max_uf - 1e-4 {
            self.scroll_visual_units = max_uf;
            self.scroll_visual_explicit = true;
            self.scroll_top_line = self.conv_max_top();
            self.scroll_sub_row = 0.0;
            self.scroll_mode = TuiScrollMode::FollowBottom;
        } else {
            self.scroll_visual_units = clamped_u;
            self.scroll_visual_explicit = true;
            let top_u = clamped_u.floor() as usize;
            let line_idx = self.line_index_at_unit(top_u);
            let line_start = self.conv_line_offsets.get(line_idx).copied().unwrap_or(0) as f64;
            let line_u = self
                .cached_conv_lines
                .get(line_idx)
                .map_or(2.0, |l| f64::from(l.height_units.max(1)));
            self.scroll_top_line = line_idx;
            self.scroll_sub_row = ((clamped_u - line_start) / line_u).clamp(0.0, 0.9999) as f32;
            if let Some(cl) = self.cached_conv_lines.get(line_idx) {
                self.scroll_mode = TuiScrollMode::Pinned(ScrollAnchor {
                    block_id: cl.block_id.clone(),
                    line_offset: cl.logical_offset,
                });
            }
        }
        self.bump_local_rev();
    }

    pub fn scroll_top_line(&self) -> usize {
        self.scroll_top_line
    }

    pub fn scroll_sub_row(&self) -> f32 {
        self.scroll_sub_row
    }

    pub fn conv_total_lines(&self) -> usize {
        self.cached_conv_lines.len()
    }

    pub fn conv_viewport_rows(&self) -> usize {
        self.last_conv_viewport_rows.max(1)
    }

    pub fn conv_max_top(&self) -> usize {
        self.cached_conv_lines
            .len()
            .saturating_sub(self.last_conv_viewport_rows.max(1))
    }

    pub fn scroll_pos_rows(&self) -> f64 {
        let max_top = self.conv_max_top();
        match self.scroll_mode {
            TuiScrollMode::FollowBottom => max_top as f64,
            TuiScrollMode::Pinned(_) => (self.scroll_top_line.min(max_top) as f64
                + f64::from(self.scroll_sub_row))
            .min(max_top as f64),
        }
    }

    pub fn conv_overflow_row(&self) -> Option<(&Buffer, RowRenderMeta)> {
        self.conv_overflow_present
            .then_some((&self.conv_overflow_buf, self.conv_overflow_meta))
    }

    pub fn cursor_position(&self) -> Position {
        self.cursor_pos
    }

    pub fn ime_position(&self, offset: usize) -> Option<Position> {
        if self.popup_input_kind.is_some() {
            let (rect, prefix) = self.last_popup_input?;
            let text = self.ime_input().virtual_text();
            let (part, _) = self.ime_input().text_for_utf16_range(0..offset);
            let col = prefix + part.width().min(text.width());
            return Some(Position::new(
                rect.x + col.min(usize::from(rect.width.saturating_sub(1))) as u16,
                rect.y,
            ));
        }
        let rect = self.last_editor_inner;
        if rect.is_empty() {
            return None;
        }
        let (col, row) = self.editor.visual_location_for_utf16_with_prefix(
            self.last_editor_wrap_width,
            &self.last_editor_inline_prefix,
            offset,
        );
        Some(Position::new(
            rect.x + col.min(usize::from(rect.width.saturating_sub(1))) as u16,
            rect.y
                + row
                    .saturating_sub(self.last_editor_scroll)
                    .min(usize::from(rect.height.saturating_sub(1))) as u16,
        ))
    }

    pub fn ime_index_at_cell(&self, col: u16, row: u16) -> Option<usize> {
        if self.popup_input_kind.is_some() {
            let (rect, prefix) = self.last_popup_input?;
            if row != rect.y || !rect_contains(rect, col, row) {
                return None;
            }
            let column = usize::from(col - rect.x).saturating_sub(prefix);
            return self
                .ime_input()
                .utf16_at_visual_location(usize::MAX, column, 0);
        }
        let rect = self.last_editor_inner;
        if !rect_contains(rect, col, row) {
            return None;
        }
        self.editor.utf16_at_visual_location_with_prefix(
            self.last_editor_wrap_width,
            &self.last_editor_inline_prefix,
            usize::from(col - rect.x),
            self.last_editor_scroll + usize::from(row - rect.y),
        )
    }

    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    pub fn hit_regions(&self) -> &[HitRegion] {
        &self.hit_regions
    }

    pub fn is_secret_input_active(&self) -> bool {
        self.secret_focused && self.secret_target.is_some()
    }

    pub fn zeroize_secret_input(&mut self) {
        self.secret_buffer = None;
        self.secret_target = None;
        self.secret_focused = false;
        self.cached_conv_key = None;
        self.bump_local_rev();
    }

    pub fn finish_secret_submission(
        &mut self,
        target: &SecretTarget,
        success: bool,
        invalid_input: Option<String>,
    ) -> bool {
        if !self.password_submissions.contains(target) {
            return false;
        }
        if !success {
            self.password_submissions.remove(target);
        }
        if self.secret_target.as_ref() != Some(target) {
            return false;
        }
        if let Some(error) = invalid_input
            && let Some(buffer) = &mut self.secret_buffer
        {
            buffer.error_message = Some(error);
        } else {
            self.zeroize_secret_input();
        }
        self.cached_conv_key = None;
        self.bump_local_rev();
        true
    }

    /// Clears transient and sensitive surface state when leaving the TUI view (e.g. switching to
    /// GUI, `/tree`, or Settings) while preserving the active session's scroll position, folds,
    /// and local notices so returning restores reading context.
    pub fn suspend_surface(&mut self) {
        self.cancel_ime();
        self.popup_input.clear();
        self.popup_input_kind = None;
        self.zeroize_secret_input();
        self.bitlocker_confirm_modal = None;
        self.popup = None;
        self.tree_panel = None;
        self.last_tree_rect = None;
        self.last_popup_rect = None;
        self.selection = None;
        self.conv_selection = None;
        self.pressed_popup_item = None;
        self.pending_fold_click = None;
        self.pending_conv_fold_click = None;
        self.focused_action = None;
        self.selected_queue_id = None;
        self.copied_feedback = None;
        self.hit_regions.clear();
        self.bump_local_rev();
    }

    pub fn reset_session_surface(&mut self) {
        self.cancel_ime();
        self.popup_input.clear();
        self.popup_input_kind = None;
        self.zeroize_secret_input();
        self.bitlocker_confirm_modal = None;
        self.dismissed_bitlocker_modals.clear();
        self.pending_bitlocker = None;
        self.bitlocker_requests.clear();
        self.rendered_session_id = None;
        self.pending_sent_echo = None;
        self.last_branch_tip = None;
        self.popup = None;
        self.tree_panel = None;
        self.last_tree_rect = None;
        self.last_popup_rect = None;
        self.selection = None;
        self.conv_selection = None;
        self.pressed_popup_item = None;
        self.pending_fold_click = None;
        self.pending_conv_fold_click = None;
        self.focused_action = None;
        self.hit_regions.clear();
        self.expanded_folds.clear();
        self.collapsed_active_folds.clear();
        self.exported_runbooks.clear();
        self.exported_runbook_rev = self.exported_runbook_rev.wrapping_add(1);
        self.copied_feedback = None;
        self.selected_queue_id = None;
        self.cached_conv_key = None;
        self.local_notices.clear();
        self.context_notice_readouts.clear();
        self.local_rev = self.local_rev.wrapping_add(1);
        self.scroll_mode = TuiScrollMode::FollowBottom;
        self.scroll_sub_row = 0.0;
        self.scroll_visual_units = 0.0;
        self.scroll_visual_explicit = false;
        self.scroll_to_bottom_badge = None;
        self.bump_local_rev();
    }

    pub fn has_tree_panel(&self) -> bool {
        self.tree_panel.is_some()
    }

    pub fn begin_optimistic_send(
        &mut self,
        session_id: Option<String>,
        text: String,
        base_user_count: usize,
    ) {
        if text.trim().is_empty() {
            return;
        }
        self.pending_sent_echo = Some(PendingSentEcho {
            session_id,
            text,
            base_user_count,
            accepted: false,
            started_at: Instant::now(),
        });
        self.scroll_mode = TuiScrollMode::FollowBottom;
        self.scroll_sub_row = 0.0;
        self.scroll_visual_explicit = false;
        self.cached_conv_key = None;
        self.bump_local_rev();
    }

    pub fn mark_optimistic_send_accepted(&mut self, session_id: String) {
        if let Some(ref mut echo) = self.pending_sent_echo
            && (echo.session_id.is_none()
                || echo.session_id.as_deref() == Some(session_id.as_str()))
        {
            echo.session_id = Some(session_id);
            echo.accepted = true;
            self.cached_conv_key = None;
            self.bump_local_rev();
        }
    }

    pub fn clear_optimistic_send(&mut self) {
        if self.pending_sent_echo.take().is_some() {
            self.cached_conv_key = None;
            self.bump_local_rev();
        }
    }

    pub fn has_pending_optimistic_send(&self) -> bool {
        self.pending_sent_echo.is_some()
    }

    pub fn record_exported_runbook(&mut self, call_id: String, delivery: RunbookDeliveryView) {
        self.exported_runbooks.insert(call_id, delivery);
        self.exported_runbook_rev = self.exported_runbook_rev.wrapping_add(1);
        self.cached_conv_key = None;
        self.bump_local_rev();
    }

    pub fn is_tree_navigating(&self) -> bool {
        self.tree_panel
            .as_ref()
            .is_some_and(TuiTreePanel::is_navigating)
    }

    pub fn tree_rect(&self) -> Option<Rect> {
        self.last_tree_rect
    }

    pub fn current_tree_load_seq(&self) -> Option<u64> {
        self.tree_panel.as_ref().map(|p| p.load_seq)
    }

    pub fn apply_session_tree(&mut self, session_id: &str, payload: &serde_json::Value) {
        if let Some(panel) = self.tree_panel.as_mut()
            && panel.session_id == session_id
        {
            panel.apply_payload(payload);
            self.bump_local_rev();
        }
    }

    pub fn apply_session_tree_for_seq(
        &mut self,
        session_id: &str,
        expected_seq: u64,
        payload: &serde_json::Value,
    ) -> bool {
        if let Some(panel) = self.tree_panel.as_mut()
            && panel.session_id == session_id
            && panel.load_seq == expected_seq
        {
            panel.apply_payload(payload);
            self.bump_local_rev();
            return true;
        }
        false
    }

    pub fn set_session_tree_error(&mut self, session_id: &str, error: String) {
        if let Some(panel) = self.tree_panel.as_mut()
            && panel.session_id == session_id
        {
            panel.set_error(error);
            self.bump_local_rev();
        }
    }

    pub fn set_session_tree_error_for_seq(
        &mut self,
        session_id: &str,
        expected_seq: u64,
        error: String,
    ) -> bool {
        if let Some(panel) = self.tree_panel.as_mut()
            && panel.session_id == session_id
            && panel.load_seq == expected_seq
        {
            panel.set_error(error);
            self.bump_local_rev();
            return true;
        }
        false
    }

    pub fn close_tree_panel_for_session(&mut self, session_id: &str) -> bool {
        if self
            .tree_panel
            .as_ref()
            .is_some_and(|p| p.session_id == session_id)
        {
            self.close_tree_panel();
            return true;
        }
        false
    }

    pub fn finish_tree_navigation(
        &mut self,
        session_id: &str,
        cancelled: bool,
        editor_text: Option<&str>,
    ) -> bool {
        let matches_panel = self
            .tree_panel
            .as_ref()
            .is_some_and(|p| p.session_id == session_id);
        if !matches_panel {
            return false;
        }
        if cancelled {
            if let Some(panel) = self.tree_panel.as_mut() {
                panel.modal = TreeModalState::None;
            }
            self.bump_local_rev();
            return false;
        }
        self.tree_panel = None;
        self.last_tree_rect = None;
        self.cancel_ime();
        self.popup_input.clear();
        self.popup_input_kind = None;
        if let Some(text) = editor_text
            && !text.trim().is_empty()
            && self.editor.text().trim().is_empty()
        {
            let owned = text.to_owned();
            let len = owned.chars().count();
            self.editor.set_text_and_cursor_char(owned, len);
        }
        self.bump_local_rev();
        true
    }

    pub fn close_tree_panel(&mut self) {
        if self.tree_panel.take().is_some() {
            self.last_tree_rect = None;
            self.cancel_ime();
            self.popup_input.clear();
            self.popup_input_kind = None;
            self.bump_local_rev();
        }
    }

    pub fn scroll_tree(&mut self, delta: isize) -> bool {
        let Some(panel) = self.tree_panel.as_mut() else {
            return false;
        };
        if panel.has_modal() {
            return true;
        }
        panel.scroll_by(delta);
        self.bump_local_rev();
        true
    }

    pub fn select_tree_modal_option(&mut self, opt: usize) -> Vec<TuiAction> {
        let Some(panel) = self.tree_panel.as_mut() else {
            return Vec::new();
        };
        let outcome = panel.select_modal_option_click(opt);
        self.sync_ime_target();
        self.bump_local_rev();
        self.apply_tree_outcome(outcome)
    }

    pub fn hover_tree_modal_option(&mut self, opt: usize) -> bool {
        let Some(panel) = self.tree_panel.as_mut() else {
            return false;
        };
        if panel.hover_modal_option(opt) {
            self.bump_local_rev();
            return true;
        }
        false
    }

    pub fn dismiss_tree_modal(&mut self) -> bool {
        let Some(panel) = self.tree_panel.as_mut() else {
            return false;
        };
        if panel.dismiss_modal() {
            self.sync_ime_target();
            self.bump_local_rev();
            return true;
        }
        false
    }

    pub fn active_tree_modal_view(&self) -> Option<TreeModalState> {
        let panel = self.tree_panel.as_ref()?;
        match &panel.modal {
            TreeModalState::ConfirmNavigate { .. } => Some(panel.modal.clone()),
            TreeModalState::CustomSummaryInput {
                target_id,
                instructions,
            } => {
                let shown = if self.popup_input_kind == Some(PopupInputKind::TreeCustomSummary)
                    && self.popup_input.is_composing()
                {
                    self.popup_input.virtual_text()
                } else {
                    instructions.clone()
                };
                Some(TreeModalState::CustomSummaryInput {
                    target_id: target_id.clone(),
                    instructions: shown,
                })
            }
            TreeModalState::None | TreeModalState::Navigating { .. } => None,
        }
    }

    fn apply_tree_outcome(&mut self, outcome: TreeKeyOutcome) -> Vec<TuiAction> {
        match outcome {
            TreeKeyOutcome::None => Vec::new(),
            TreeKeyOutcome::Close => {
                self.close_tree_panel();
                Vec::new()
            }
            TreeKeyOutcome::Notify(msg) => vec![TuiAction::ShowNotice(msg)],
            TreeKeyOutcome::Error(msg) => vec![TuiAction::ShowError(msg)],
            TreeKeyOutcome::CopyText(text) => vec![
                TuiAction::CopyToClipboard(text),
                TuiAction::ShowNotice("已复制所选分支节点内容".to_owned()),
            ],
            TreeKeyOutcome::Navigate {
                session_id,
                entry_id,
                summarize,
                custom_instructions,
            } => vec![TuiAction::NavigateTreeEntry {
                session_id,
                entry_id,
                summarize,
                custom_instructions,
            }],
            TreeKeyOutcome::AbortNavigate { session_id } => {
                vec![TuiAction::AbortTreeNavigate { session_id }]
            }
        }
    }

    pub fn accepts_ime(&self) -> bool {
        if self.is_bitlocker_modal_active() {
            return false;
        }
        if let Some(ref panel) = self.tree_panel {
            return panel.active_text_input().is_some();
        }
        matches!(
            &self.popup,
            None | Some(
                TuiPopup::SlashCompletion { .. }
                    | TuiPopup::FileCompletion { .. }
                    | TuiPopup::RenameSession { .. }
                    | TuiPopup::ResumeSession { .. }
                    | TuiPopup::SelectModel { .. }
            )
        )
    }

    fn popup_text_field(&self) -> Option<(PopupInputKind, &str)> {
        if let Some(ref panel) = self.tree_panel {
            return match &panel.modal {
                TreeModalState::None => Some((PopupInputKind::TreeSearch, &panel.search_query)),
                TreeModalState::CustomSummaryInput { instructions, .. } => {
                    Some((PopupInputKind::TreeCustomSummary, instructions))
                }
                TreeModalState::ConfirmNavigate { .. } | TreeModalState::Navigating { .. } => None,
            };
        }
        match self.popup.as_ref()? {
            TuiPopup::RenameSession { draft_title } => Some((PopupInputKind::Rename, draft_title)),
            TuiPopup::ResumeSession { query, .. } => Some((PopupInputKind::Resume, query)),
            TuiPopup::SelectModel { query, .. } => Some((PopupInputKind::Model, query)),
            _ => None,
        }
    }

    pub fn sync_ime_target(&mut self) -> bool {
        let kind = self.popup_text_field().map(|(kind, _)| kind);
        let changed = self.popup_input_kind != kind;
        if changed {
            self.cancel_ime();
            self.popup_input.clear();
            self.popup_input_kind = kind;
        }
        if let Some((_, value)) = self.popup_text_field()
            && self.popup_input.text() != value
        {
            let value = value.to_owned();
            let len = value.chars().count();
            self.popup_input.set_text_and_cursor_char(value, len);
        }
        changed
    }

    pub fn ime_input(&self) -> &TuiEditor {
        if self.popup_input_kind.is_some() {
            &self.popup_input
        } else {
            &self.editor
        }
    }

    pub fn ime_input_mut(&mut self) -> &mut TuiEditor {
        if self.popup_input_kind.is_some() {
            &mut self.popup_input
        } else {
            &mut self.editor
        }
    }

    pub fn cancel_ime(&mut self) -> bool {
        self.popup_input.cancel_preedit() | self.editor.cancel_preedit()
    }

    /// Copy only committed text from the popup editor and refresh its own result list.
    pub fn commit_popup_input(&mut self, snapshot: &ClientSnapshot) -> bool {
        let Some(kind) = self.popup_input_kind else {
            return false;
        };
        let text = self.popup_input.text().to_owned();
        if matches!(
            kind,
            PopupInputKind::TreeSearch | PopupInputKind::TreeCustomSummary
        ) {
            if let Some(panel) = self.tree_panel.as_mut() {
                panel.apply_text_input(text);
                return true;
            }
            return false;
        }
        match &mut self.popup {
            Some(TuiPopup::RenameSession { draft_title }) => *draft_title = text,
            Some(TuiPopup::ResumeSession {
                query,
                items,
                selected,
            }) => {
                *query = text;
                *items = filter_sessions(&snapshot.sessions, query);
                *selected = 0;
            }
            Some(TuiPopup::SelectModel {
                query,
                items,
                selected,
            }) => {
                *query = text;
                *items = filter_models(snapshot, query);
                *selected = 0;
            }
            _ => return false,
        }
        true
    }

    pub fn open_model_picker(&mut self, snapshot: &ClientSnapshot) {
        self.popup = Some(TuiPopup::SelectModel {
            query: String::new(),
            items: filter_models(snapshot, ""),
            selected: 0,
        });
        self.bump_local_rev();
    }

    pub fn wants_tab(&self) -> bool {
        if self.tree_panel.is_some() {
            return true;
        }
        match &self.popup {
            Some(TuiPopup::SlashCompletion { items, .. }) => !items.is_empty(),
            Some(TuiPopup::FileCompletion { items, .. }) => !items.is_empty(),
            Some(_) => false,
            None => {
                self.pending_bitlocker
                    .as_ref()
                    .is_some_and(|r| !r.is_expired())
                    || self.is_bitlocker_modal_active()
            }
        }
    }

    pub fn wants_shift_tab(&self) -> bool {
        if self.is_bitlocker_confirm_modal_active() {
            return true;
        }
        if self.is_bitlocker_modal_active() {
            return false;
        }
        if self.tree_panel.is_some() {
            return true;
        }
        self.popup.is_none()
    }

    fn popup_item_identity(&self, index: usize) -> Option<String> {
        let id = match self.popup.as_ref()? {
            TuiPopup::SlashCompletion { items, .. } => {
                format!("slash:{}", items.get(index)?.command)
            }
            TuiPopup::FileCompletion { items, .. } => format!("file:{}", items.get(index)?),
            TuiPopup::ResumeSession { items, .. } => format!("resume:{}", items.get(index)?.id),
            TuiPopup::SelectModel { items, .. } => format!(
                "model:{:?}",
                (&items.get(index)?.provider, &items.get(index)?.id)
            ),
            TuiPopup::SelectThinking { levels, .. } => format!("thinking:{}", levels.get(index)?),
            TuiPopup::LogoutProvider {
                items,
                confirming: None,
                ..
            } => format!("logout:{}", items.get(index)?.id),
            _ => return None,
        };
        Some(id)
    }

    pub fn reset_branding_clock(&mut self) {
        self.branding_started_at = Instant::now();
        self.branding_scroll_frozen = false;
        self.local_notices.clear();
        self.context_notice_readouts.clear();
        self.local_rev = self.local_rev.wrapping_add(1);
        self.scroll_mode = TuiScrollMode::FollowBottom;
        self.scroll_sub_row = 0.0;
        self.bump_local_rev();
    }

    pub fn has_active_copied_feedback(&self) -> bool {
        self.copied_feedback.is_some()
    }

    pub fn active_copied_key(&self) -> Option<&str> {
        self.copied_feedback
            .as_ref()
            .and_then(|(key, at)| (at.elapsed() < COPIED_FEEDBACK_DURATION).then_some(key.as_str()))
    }

    pub fn branding_frame_key(
        &self,
        has_messages: bool,
        running: bool,
        frozen: bool,
    ) -> Option<u128> {
        let tree_spinning = self
            .tree_panel
            .as_ref()
            .is_some_and(|p| p.loading || p.is_navigating());
        if !frozen && (running || tree_spinning) {
            return Some(self.branding_started_at.elapsed().as_millis() / 80);
        }
        if self
            .copied_feedback
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= COPIED_FEEDBACK_DURATION)
        {
            return Some(self.branding_started_at.elapsed().as_millis() / 80);
        }
        self.is_branding_animating(has_messages, frozen)
            .then(|| self.branding_started_at.elapsed().as_millis() / 100)
    }

    pub fn is_branding_animating(&self, has_messages: bool, animations_frozen: bool) -> bool {
        if has_messages
            || self.branding_scroll_frozen
            || animations_frozen
            || !matches!(self.scroll_mode, TuiScrollMode::FollowBottom)
        {
            return false;
        }
        self.branding_started_at.elapsed().as_secs_f32() < BRANDING_FREEZE_AT_SECS
    }

    pub fn apply_file_completion_results(
        &mut self,
        request_id: u64,
        query: &str,
        files: Vec<String>,
    ) {
        if let Some(TuiPopup::FileCompletion {
            request_id: current_request,
            query: ref cur_q,
            ref mut items,
            ref mut selected,
            ..
        }) = self.popup
            && current_request == request_id
            && cur_q == query
        {
            *items = files;
            *selected = (*selected).min(items.len().saturating_sub(1));
            self.bump_local_rev();
        }
    }

    pub fn scroll_lines(&mut self, delta: isize) {
        if delta < 0 {
            self.branding_scroll_frozen = true;
        }
        let max_top = self.conv_max_top();
        let cur = match self.scroll_mode {
            TuiScrollMode::FollowBottom => max_top,
            TuiScrollMode::Pinned(_) => self.scroll_top_line.min(max_top),
        };
        let next = if delta < 0 {
            cur.saturating_sub(delta.unsigned_abs())
        } else {
            cur.saturating_add(delta as usize).min(max_top)
        };
        if next != self.scroll_top_line || self.scroll_sub_row != 0.0 {
            self.selection = None;
            self.conv_selection = None;
        }
        self.scroll_top_line = next;
        self.scroll_sub_row = 0.0;
        self.scroll_visual_explicit = false;
        if next >= max_top {
            self.scroll_mode = TuiScrollMode::FollowBottom;
        } else if let Some(cl) = self.cached_conv_lines.get(next) {
            self.scroll_mode = TuiScrollMode::Pinned(ScrollAnchor {
                block_id: cl.block_id.clone(),
                line_offset: cl.logical_offset,
            });
        }
        self.bump_local_rev();
    }

    /// Sets the continuous fractional row scroll position (`0.0..=max_top`), enabling
    /// sub-row pixel clipping and smooth wheel interpolation without anchor drift.
    pub fn set_scroll_pos_rows(&mut self, target_pos: f64) {
        let max_top = self.conv_max_top();
        let max_f = max_top as f64;
        let clamped = target_pos.clamp(0.0, max_f);
        let prev_pos = self.scroll_top_line as f64 + f64::from(self.scroll_sub_row);
        if (clamped - prev_pos).abs() > 1e-3 {
            self.selection = None;
            self.conv_selection = None;
        }
        self.scroll_visual_explicit = false;
        if clamped + 1e-4 < max_f {
            self.branding_scroll_frozen = true;
        }
        if max_top == 0 || clamped >= max_f - 1e-4 {
            self.scroll_top_line = max_top;
            self.scroll_sub_row = 0.0;
            self.scroll_mode = TuiScrollMode::FollowBottom;
        } else {
            let top = clamped.floor() as usize;
            let frac = (clamped - top as f64).clamp(0.0, 0.9999) as f32;
            self.scroll_top_line = top;
            self.scroll_sub_row = frac;
            if let Some(cl) = self.cached_conv_lines.get(top) {
                self.scroll_mode = TuiScrollMode::Pinned(ScrollAnchor {
                    block_id: cl.block_id.clone(),
                    line_offset: cl.logical_offset,
                });
            }
        }
        self.bump_local_rev();
    }

    /// Routes mouse-wheel scrolling to an open popup list when present so scrolling does not
    /// leak into the conversation pane behind the popup.
    pub fn scroll_popup(&mut self, delta: isize) -> bool {
        let Some(popup) = self.popup.as_mut() else {
            return false;
        };
        let step_sel = |sel: &mut usize, len: usize| {
            if len == 0 || delta == 0 {
                return;
            }
            let max_idx = len - 1;
            *sel = if delta < 0 {
                sel.saturating_sub(delta.unsigned_abs())
            } else {
                sel.saturating_add(delta as usize).min(max_idx)
            };
        };
        match popup {
            TuiPopup::SlashCompletion {
                items, selected, ..
            } => step_sel(selected, items.len()),
            TuiPopup::FileCompletion {
                items, selected, ..
            } => step_sel(selected, items.len()),
            TuiPopup::ResumeSession {
                items, selected, ..
            } => step_sel(selected, items.len()),
            TuiPopup::SelectModel {
                items, selected, ..
            } => step_sel(selected, items.len()),
            TuiPopup::SelectThinking { levels, selected } => step_sel(selected, levels.len()),
            TuiPopup::LogoutProvider {
                items, selected, ..
            } => step_sel(selected, items.len()),
            TuiPopup::RenameSession { .. } | TuiPopup::ConfirmOutboxDestructive { .. } => {}
        }
        self.bump_local_rev();
        true
    }

    pub fn is_conv_selection_dragging(&self) -> bool {
        self.conv_selection.as_ref().is_some_and(|s| s.dragging)
    }

    pub fn has_pending_conv_pointer(&self) -> bool {
        self.pending_conv_fold_click.is_some() || self.is_conv_selection_dragging()
    }

    pub fn mouse_down_conv(&mut self, col: u16, line_idx: usize) -> Vec<TuiAction> {
        if self.is_bitlocker_modal_active() {
            return Vec::new();
        }
        self.pressed_popup_item = None;
        self.pending_fold_click = None;
        self.pending_conv_fold_click = None;
        self.focused_action = None;
        self.selection = None;
        let rel_col = col.saturating_sub(self.last_conv_rect.x);
        if let Some(cl) = self.cached_conv_lines.get(line_idx) {
            for h in cl.hits.iter().rev() {
                if rel_col >= h.col_start && rel_col < h.col_end {
                    if matches!(h.action, HitAction::ToggleFold(_)) {
                        self.pending_conv_fold_click = Some((col, line_idx, h.action.clone()));
                        self.conv_selection = Some(ConvLineSelection::start(col, line_idx));
                        self.bump_local_rev();
                        return Vec::new();
                    }
                    let action = h.action.clone();
                    return self.dispatch_hit_action(action);
                }
            }
        }
        self.selected_queue_id = None;
        self.conv_selection = Some(ConvLineSelection::start(col, line_idx));
        self.bump_local_rev();
        Vec::new()
    }

    pub fn mouse_move_conv(&mut self, col: u16, line_idx: usize) {
        if self.is_bitlocker_modal_active() {
            return;
        }
        if let Some((start_col, start_line, _)) = &self.pending_conv_fold_click
            && (col != *start_col || line_idx != *start_line)
        {
            self.pending_conv_fold_click = None;
        }
        if let Some(ref mut sel) = self.conv_selection
            && sel.dragging
        {
            sel.update(col, line_idx);
            self.bump_local_rev();
        }
    }

    pub fn release_mouse_conv(&mut self, target: Option<(u16, usize)>) -> Vec<TuiAction> {
        if self.is_bitlocker_modal_active() {
            return Vec::new();
        }
        if let Some((start_col, start_line, action)) = self.pending_conv_fold_click.take()
            && target == Some((start_col, start_line))
        {
            self.conv_selection = None;
            return self.dispatch_hit_action(action);
        }
        if let Some((col, line_idx)) = target {
            if let Some(ref mut sel) = self.conv_selection
                && sel.dragging
            {
                sel.update(col, line_idx);
                sel.finish();
                if sel.is_empty() {
                    self.conv_selection = None;
                }
                self.bump_local_rev();
            }
        } else if let Some(ref mut sel) = self.conv_selection {
            sel.finish();
            if sel.is_empty() {
                self.conv_selection = None;
            }
            self.bump_local_rev();
        }
        Vec::new()
    }

    fn copy_conv_selection(&self, selection: ConvLineSelection) -> String {
        if selection.is_empty() {
            return String::new();
        }
        let ((start_line, _), (end_line, _)) = selection.ordered();
        let mut out = String::new();
        let mut previous: Option<(&str, usize, &str)> = None;
        for line_idx in start_line..=end_line.min(self.cached_conv_lines.len().saturating_sub(1)) {
            let Some(line) = self.cached_conv_lines.get(line_idx) else {
                break;
            };
            if let Some(copy) = &line.copy_slice {
                let mut x = usize::from(self.last_conv_rect.x) + copy.start_col;
                let mut text = String::new();
                for glyph in copy.text.graphemes(true) {
                    let next = x + glyph.width().max(1);
                    if (x..next).any(|col| selection.contains(col as u16, line_idx)) {
                        text.push_str(glyph);
                    }
                    x = next;
                }
                if text.is_empty() && !copy.text.is_empty() {
                    continue;
                }
                let cleaned = strip_tui_chrome_glyphs_verbatim(&text);
                if let Some((block, prev_line, trailing_spaces)) = previous {
                    if copy.soft_continuation && block == line.block_id && prev_line + 1 == line_idx
                    {
                        out.push_str(trailing_spaces);
                    } else {
                        out.push('\n');
                    }
                }
                out.push_str(&cleaned);
                previous = Some((&line.block_id, line_idx, &copy.hidden_trailing_spaces));
            } else if let Some(cleaned) =
                extract_conv_line_fallback(&line.line, usize::from(self.last_conv_rect.x), |col| {
                    selection.contains(col, line_idx)
                })
            {
                if previous.is_some() {
                    out.push('\n');
                }
                out.push_str(&cleaned);
                previous = Some((&line.block_id, line_idx, ""));
            }
        }
        out
    }

    pub fn mouse_down(&mut self, col: u16, row: u16) -> Vec<TuiAction> {
        if self.is_bitlocker_modal_active() {
            return Vec::new();
        }
        self.pressed_popup_item = None;
        self.pending_fold_click = None;
        self.pending_conv_fold_click = None;
        self.conv_selection = None;
        self.focused_action = None;
        if self.popup.is_some() {
            if let Some(index) = self.popup_item_at(col, row)
                && let Some(identity) = self.popup_item_identity(index)
            {
                self.pressed_popup_item = Some((index, identity));
                return Vec::new();
            }
            let inside_popup = self
                .last_popup_rect
                .is_some_and(|r| rect_contains(r, col, row));
            let inside_editor_for_inline = matches!(
                self.popup,
                Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. })
            ) && rect_contains(self.last_editor_rect, col, row);
            if !inside_popup && !inside_editor_for_inline {
                self.cancel_ime();
                self.popup_input.clear();
                self.popup_input_kind = None;
                self.popup = None;
                self.last_popup_rect = None;
                self.bump_local_rev();
            }
            return Vec::new();
        }
        // Check clickable hit regions first
        for region in self.hit_regions.iter().rev() {
            if region.contains(col, row) {
                if matches!(region.action, HitAction::ToggleFold(_)) {
                    let pos = Position::new(col, row);
                    self.pending_fold_click = Some((pos, region.action.clone()));
                    self.selection = Some(CellSelection::start(pos));
                    self.bump_local_rev();
                    return Vec::new();
                }
                return self.dispatch_hit_action(region.action.clone());
            }
        }
        self.selected_queue_id = None;
        if rect_contains(self.last_editor_rect, col, row) {
            self.editor.clear_selection();
            self.selection = None;
            self.bump_local_rev();
            if rect_contains(self.last_editor_inner, col, row)
                && self.editor.click_visual_caret_with_prefix(
                    self.last_editor_wrap_width,
                    &self.last_editor_inline_prefix,
                    self.last_editor_scroll + usize::from(row - self.last_editor_inner.y),
                    usize::from(col - self.last_editor_inner.x),
                )
            {
                return vec![TuiAction::DraftMutated];
            }
            return Vec::new();
        }
        self.selection = Some(CellSelection::start(Position::new(col, row)));
        self.bump_local_rev();
        Vec::new()
    }

    pub fn mouse_move(&mut self, col: u16, row: u16) {
        if self.is_bitlocker_modal_active() {
            return;
        }
        if let Some((start_pos, _)) = &self.pending_fold_click
            && (col != start_pos.x || row != start_pos.y)
        {
            self.pending_fold_click = None;
        }
        if let Some(ref mut sel) = self.selection
            && sel.dragging
        {
            sel.update(Position::new(col, row));
            self.bump_local_rev();
        }
    }

    pub fn mouse_up(&mut self, col: u16, row: u16) {
        if let Some(ref mut sel) = self.selection
            && sel.dragging
        {
            sel.update(Position::new(col, row));
            sel.finish();
            if sel.is_empty() {
                self.selection = None;
            }
            self.bump_local_rev();
        }
    }

    fn copy_selection(&self, selection: CellSelection) -> String {
        if selection.is_empty() {
            return String::new();
        }
        let (start, end) = selection.ordered();
        let mut out = String::new();
        let mut previous: Option<(&str, u16, &str)> = None;
        let top = self.last_conv_rect.y;
        let bottom = self.last_conv_rect.bottom();
        for row in start.y.max(top)..=end.y.min(bottom.saturating_sub(1)) {
            let Some(line) = self
                .cached_conv_lines
                .get(self.scroll_top_line + usize::from(row - top))
            else {
                break;
            };
            if let Some(copy) = &line.copy_slice {
                let mut x = usize::from(self.last_conv_rect.x) + copy.start_col;
                let mut text = String::new();
                for glyph in copy.text.graphemes(true) {
                    let next = x + glyph.width().max(1);
                    if (x..next).any(|col| selection.contains(col as u16, row)) {
                        text.push_str(glyph);
                    }
                    x = next;
                }
                if text.is_empty() && !copy.text.is_empty() {
                    continue;
                }
                let cleaned = strip_tui_chrome_glyphs_verbatim(&text);
                if let Some((block, prev_row, trailing_spaces)) = previous {
                    if copy.soft_continuation && block == line.block_id && prev_row + 1 == row {
                        out.push_str(trailing_spaces);
                    } else {
                        out.push('\n');
                    }
                }
                out.push_str(&cleaned);
                previous = Some((&line.block_id, row, &copy.hidden_trailing_spaces));
            } else if let Some(cleaned) =
                extract_conv_line_fallback(&line.line, usize::from(self.last_conv_rect.x), |col| {
                    selection.contains(col, row)
                })
            {
                if previous.is_some() {
                    out.push('\n');
                }
                out.push_str(&cleaned);
                previous = Some((&line.block_id, row, ""));
            }
        }
        out
    }

    fn popup_item_at(&self, col: u16, row: u16) -> Option<usize> {
        self.hit_regions
            .iter()
            .find_map(|region| match region.action {
                HitAction::SelectPopupItem(i) if region.contains(col, row) => Some(i),
                _ => None,
            })
    }

    pub fn release_mouse(&mut self, cell: Option<(u16, u16)>) -> Vec<TuiAction> {
        if self.is_bitlocker_modal_active() {
            return Vec::new();
        }
        if let Some((start_pos, action)) = self.pending_fold_click.take()
            && cell == Some((start_pos.x, start_pos.y))
        {
            self.selection = None;
            return self.dispatch_hit_action(action);
        }
        if let Some((index, identity)) = self.pressed_popup_item.take()
            && let Some((col, row)) = cell
            && self.popup_item_at(col, row) == Some(index)
            && self.popup_item_identity(index).as_ref() == Some(&identity)
        {
            self.dispatch_hit_action(HitAction::SelectPopupItem(index));
            let sid = self.rendered_session_id.clone();
            return self.confirm_popup(sid.as_deref());
        }
        if let Some((col, row)) = cell {
            self.mouse_up(col, row);
        } else if let Some(selection) = &mut self.selection {
            selection.finish();
            self.bump_local_rev();
        }
        Vec::new()
    }

    fn dispatch_hit_action(&mut self, action: HitAction) -> Vec<TuiAction> {
        self.selection = None;
        self.conv_selection = None;
        self.bump_local_rev();
        match action {
            HitAction::CopyText { key, text } => {
                self.copied_feedback = Some((key, Instant::now()));
                vec![
                    TuiAction::CopyToClipboard(text),
                    TuiAction::ShowNotice("已复制到剪贴板。".to_owned()),
                ]
            }
            HitAction::ToggleFold(id) => {
                if let Some(active_id) = id.strip_prefix("active:") {
                    if !self.collapsed_active_folds.remove(active_id) {
                        self.collapsed_active_folds.insert(active_id.to_owned());
                    }
                } else if !self.expanded_folds.remove(&id) {
                    self.expanded_folds.insert(id);
                }
                self.fold_rev = self.fold_rev.wrapping_add(1);
                Vec::new()
            }
            HitAction::ExportRunbook {
                entry_id,
                runbook_id,
            } => {
                vec![TuiAction::ExportRunbook {
                    entry_id,
                    runbook_id,
                }]
            }
            HitAction::OpenRunbook {
                entry_id,
                runbook_id,
            } => {
                vec![TuiAction::OpenRunbook {
                    entry_id,
                    runbook_id,
                }]
            }
            HitAction::FocusBitlockerInput { request_id } => {
                self.focus_secret_request(&request_id);
                Vec::new()
            }
            HitAction::ConfirmBitlockerDecrypt { request_id } => {
                vec![TuiAction::ConfirmBitlockerDecrypt { request_id }]
            }
            HitAction::CancelBitlocker { request_id } => {
                self.zeroize_secret_input();
                vec![TuiAction::CancelBitlocker { request_id }]
            }
            HitAction::OutboxRetry {
                session_id,
                client_message_id,
            } => vec![TuiAction::OutboxRetry {
                session_id,
                client_message_id,
            }],
            HitAction::OutboxEdit {
                session_id,
                client_message_id,
                is_uncertain,
            } => {
                if is_uncertain {
                    self.popup = Some(TuiPopup::ConfirmOutboxDestructive {
                        session_id,
                        client_message_id,
                        is_edit: true,
                        expected_draft_revision: None,
                        message: "该消息发送状态待确认，直接编辑可能导致重复推理，建议先点「重试核对」。确认仍要编辑回填？".to_owned(),
                    });
                    Vec::new()
                } else {
                    vec![TuiAction::OutboxEdit {
                        session_id,
                        client_message_id,
                        expected_draft_revision: None,
                    }]
                }
            }
            HitAction::OutboxRemove {
                session_id,
                client_message_id,
                is_uncertain,
            } => {
                if is_uncertain {
                    self.popup = Some(TuiPopup::ConfirmOutboxDestructive {
                        session_id,
                        client_message_id,
                        is_edit: false,
                        expected_draft_revision: None,
                        message: "该消息发送状态待确认，移除仅清理本地条目，若服务端已接收将继续执行。确认移除？".to_owned(),
                    });
                    Vec::new()
                } else {
                    vec![TuiAction::OutboxRemove {
                        session_id,
                        client_message_id,
                    }]
                }
            }
            HitAction::SelectQueueItem(id) => {
                self.selection = None;
                self.selected_queue_id = Some(id);
                Vec::new()
            }
            HitAction::SelectPopupItem(idx) => {
                if let Some(ref mut p) = self.popup {
                    match p {
                        TuiPopup::SlashCompletion {
                            selected, items, ..
                        } if idx < items.len() => {
                            *selected = idx;
                        }
                        TuiPopup::FileCompletion {
                            selected, items, ..
                        } if idx < items.len() => {
                            *selected = idx;
                        }
                        TuiPopup::ResumeSession {
                            selected, items, ..
                        } if idx < items.len() => {
                            *selected = idx;
                        }
                        TuiPopup::SelectModel {
                            selected, items, ..
                        } if idx < items.len() => {
                            *selected = idx;
                        }
                        TuiPopup::SelectThinking { selected, levels } if idx < levels.len() => {
                            *selected = idx;
                        }
                        TuiPopup::LogoutProvider {
                            selected, items, ..
                        } if idx < items.len() => {
                            *selected = idx;
                        }
                        _ => {}
                    }
                }
                Vec::new()
            }
            HitAction::TreeSelectRow(idx) => {
                let outcome = self
                    .tree_panel
                    .as_mut()
                    .map_or(TreeKeyOutcome::None, |p| p.select_row_click(idx));
                self.apply_tree_outcome(outcome)
            }
            HitAction::TreeToggleFold(entry_id) => {
                if let Some(panel) = self.tree_panel.as_mut() {
                    panel.toggle_fold_by_id(&entry_id);
                }
                Vec::new()
            }
            HitAction::TreeSelectFilter(idx) => {
                if let Some(panel) = self.tree_panel.as_mut() {
                    panel.select_filter(TuiTreeFilter::from_index(idx));
                }
                Vec::new()
            }
            HitAction::TreeSelectModalOption(opt) => {
                let outcome = self
                    .tree_panel
                    .as_mut()
                    .map_or(TreeKeyOutcome::None, |p| p.select_modal_option_click(opt));
                self.apply_tree_outcome(outcome)
            }
            HitAction::ScrollToBottom => {
                self.scroll_to_bottom();
                Vec::new()
            }
            HitAction::FocusEditor => {
                self.zeroize_secret_input();
                Vec::new()
            }
        }
    }

    fn focus_secret_request(&mut self, request_id: &str) {
        let Some(sid) = self.rendered_session_id.clone() else {
            return;
        };
        let Some(request) = self
            .bitlocker_requests
            .iter()
            .find(|r| r.request_id == request_id && !r.is_expired())
            .cloned()
        else {
            return;
        };
        if request.kind != BitLockerRequestKind::Password {
            self.zeroize_secret_input();
            self.dismissed_bitlocker_modals.remove(&request.request_id);
            self.bitlocker_confirm_modal = Some(BitlockerConfirmModalState {
                session_id: sid.clone(),
                tool_call_id: request.tool_call_id,
                request_id: request.request_id,
                selected: 0,
            });
            self.selection = None;
            self.conv_selection = None;
            self.pending_fold_click = None;
            self.bump_local_rev();
            return;
        }
        let target = SecretTarget {
            session_id: sid,
            tool_call_id: request.tool_call_id,
            request_id: request.request_id,
        };
        if self.password_submissions.contains(&target) {
            return;
        }
        self.bitlocker_confirm_modal = None;
        if self.secret_target.as_ref() != Some(&target) {
            self.zeroize_secret_input();
            self.secret_buffer = Some(TuiSecretBuffer::new(request_id));
            self.secret_target = Some(target);
        }
        self.selection = None;
        self.pending_fold_click = None;
        self.secret_focused = true;
    }

    fn secret_target_is_live(&self, snapshot: &ClientSnapshot, sid: Option<&str>) -> bool {
        self.secret_target.as_ref().is_some_and(|target| {
            sid == Some(target.session_id.as_str()) && target.is_live(snapshot)
        })
    }

    pub fn handle_paste_text(
        &mut self,
        text: &str,
        snapshot: &ClientSnapshot,
        active_sid: Option<&str>,
    ) -> Vec<TuiAction> {
        if snapshot.channel_mode.is_web_active() {
            self.reset_session_surface();
            return Vec::new();
        }
        self.bump_local_rev();
        if self.is_secret_input_active() {
            if !self.secret_target_is_live(snapshot, active_sid) {
                self.zeroize_secret_input();
            } else if let Some(ref mut sb) = self.secret_buffer
                && self
                    .secret_target
                    .as_ref()
                    .is_some_and(|target| !self.password_submissions.contains(target))
            {
                sb.try_paste_str(text);
                self.cached_conv_key = None;
            }
            return Vec::new();
        }
        if self.is_bitlocker_confirm_modal_active() {
            return Vec::new();
        }
        self.sync_ime_target();
        if !self.accepts_ime() {
            return Vec::new();
        }
        if self.popup_input_kind.is_some() {
            self.popup_input
                .insert_str(&text.replace(['\r', '\n'], " "));
            self.commit_popup_input(snapshot);
            return Vec::new();
        }
        self.editor.insert_str(text);
        let mut actions = vec![TuiAction::DraftMutated];
        self.refresh_inline_completion(snapshot, active_sid, &mut actions);
        actions
    }

    pub fn handle_key(
        &mut self,
        key: TuiKey,
        snapshot: &ClientSnapshot,
        active_session: Option<&SessionViewSnapshot>,
        active_sid: Option<&str>,
        draft_has_images: bool,
        current_font_size: u16,
    ) -> Vec<TuiAction> {
        if snapshot.channel_mode.is_web_active() {
            self.reset_session_surface();
            return Vec::new();
        }
        self.bump_local_rev();

        // Global font shortcuts
        match key {
            TuiKey::FontIncrease => {
                let next = (current_font_size + 1).clamp(MIN_TUI_FONT_SIZE, MAX_TUI_FONT_SIZE);
                return vec![TuiAction::UpdateFontSize(next)];
            }
            TuiKey::FontDecrease => {
                let next = current_font_size
                    .saturating_sub(1)
                    .clamp(MIN_TUI_FONT_SIZE, MAX_TUI_FONT_SIZE);
                return vec![TuiAction::UpdateFontSize(next)];
            }
            TuiKey::FontReset => {
                return vec![TuiAction::UpdateFontSize(DEFAULT_TUI_FONT_SIZE)];
            }
            TuiKey::PageUp if self.tree_panel.is_none() => {
                let step = (self.last_conv_viewport_rows / 2).max(4) as f64;
                let next = self.scroll_visual_pos_rows() - step;
                self.set_scroll_visual_pos_rows(next);
                return Vec::new();
            }
            TuiKey::PageDown if self.tree_panel.is_none() => {
                let step = (self.last_conv_viewport_rows / 2).max(4) as f64;
                let next = self.scroll_visual_pos_rows() + step;
                self.set_scroll_visual_pos_rows(next);
                return Vec::new();
            }
            TuiKey::CtrlC | TuiKey::CtrlShiftC => {
                let allow_abort = matches!(key, TuiKey::CtrlC);
                if self.is_bitlocker_modal_active() {
                    return Vec::new();
                }
                if let Some(csel) = self.conv_selection.take() {
                    let copied = self.copy_conv_selection(csel);
                    if !copied.is_empty() {
                        return vec![
                            TuiAction::CopyToClipboard(copied),
                            TuiAction::ShowNotice("已复制选中文本。".to_owned()),
                        ];
                    }
                    return Vec::new();
                }
                if let Some(sel) = self.selection.take() {
                    let copied = self.copy_selection(sel);
                    if !copied.is_empty() {
                        return vec![
                            TuiAction::CopyToClipboard(copied),
                            TuiAction::ShowNotice("已复制选中文本。".to_owned()),
                        ];
                    }
                    return Vec::new();
                }
                if self.tree_panel.is_some() {
                    let outcome = self
                        .tree_panel
                        .as_mut()
                        .map_or(TreeKeyOutcome::None, |panel| panel.handle_key(key));
                    return self.apply_tree_outcome(outcome);
                }
                if self.editor.is_all_selected() {
                    let copied = self.editor.text().to_owned();
                    self.editor.clear_selection();
                    if !copied.is_empty() {
                        return vec![
                            TuiAction::CopyToClipboard(copied),
                            TuiAction::ShowNotice("已复制输入内容。".to_owned()),
                        ];
                    }
                    return Vec::new();
                }
                if allow_abort
                    && active_session.is_some_and(|s| s.running)
                    && let Some(sid) = active_sid
                {
                    return vec![TuiAction::AbortSession(sid.to_owned())];
                }
                return Vec::new();
            }
            TuiKey::CtrlX => {
                if self.is_bitlocker_modal_active() {
                    return Vec::new();
                }
                if self.tree_panel.is_some() {
                    let outcome = self
                        .tree_panel
                        .as_mut()
                        .map_or(TreeKeyOutcome::None, |panel| {
                            panel.handle_key(TuiKey::CtrlShiftC)
                        });
                    return self.apply_tree_outcome(outcome);
                }
                if self.editor.is_all_selected() {
                    let cut = self.editor.text().to_owned();
                    self.editor.clear_text();
                    let mut actions = vec![TuiAction::DraftMutated];
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                    if !cut.is_empty() {
                        actions.push(TuiAction::CopyToClipboard(cut));
                        actions.push(TuiAction::ShowNotice("已剪切输入内容。".to_owned()));
                    }
                    return actions;
                }
                return Vec::new();
            }
            TuiKey::CtrlV => {
                return vec![TuiAction::RequestClipboardPaste];
            }
            _ => {}
        }

        // Active bottom-half `/tree` panel owns all keyboard input until dismissed
        if self.tree_panel.is_some() {
            if matches!(key, TuiKey::Escape) && self.cancel_ime() {
                return Vec::new();
            }
            let outcome = self
                .tree_panel
                .as_mut()
                .map_or(TreeKeyOutcome::None, |panel| panel.handle_key(key));
            return self.apply_tree_outcome(outcome);
        }

        // Priority Escape chain: 1. IME preedit -> 2. Popup -> 3. BitLocker password -> 4. Selection -> 5. Abort running
        if matches!(key, TuiKey::Escape) {
            if self.cancel_ime() {
                return Vec::new();
            }
            if let Some(TuiPopup::LogoutProvider {
                ref mut confirming, ..
            }) = self.popup
                && confirming.is_some()
            {
                *confirming = None;
                return Vec::new();
            }
            if self.popup.take().is_some() {
                self.last_popup_rect = None;
                return Vec::new();
            }
            if self.secret_focused {
                self.zeroize_secret_input();
                return Vec::new();
            }
            if self.dismiss_bitlocker_modal() {
                return Vec::new();
            }
            if self.selected_queue_id.take().is_some() {
                return Vec::new();
            }
            if self.selection.take().is_some()
                || self.conv_selection.take().is_some()
                || self.focused_action.take().is_some()
            {
                return Vec::new();
            }
            if active_session.is_some_and(|s| s.running)
                && let Some(sid) = active_sid
            {
                return vec![TuiAction::AbortSession(sid.to_owned())];
            }
            return Vec::new();
        }

        // BitLocker secret input mode
        if self.is_secret_input_active() {
            if matches!(key, TuiKey::Tab) {
                self.zeroize_secret_input();
                return Vec::new();
            }
            if !self.secret_target_is_live(snapshot, active_sid) {
                self.zeroize_secret_input();
                return Vec::new();
            }
            let Some(target) = self.secret_target.clone() else {
                return Vec::new();
            };
            if self.password_submissions.contains(&target) {
                return Vec::new();
            }
            self.cached_conv_key = None;
            match key {
                TuiKey::Backspace | TuiKey::Delete => {
                    if let Some(ref mut sb) = self.secret_buffer {
                        sb.backspace();
                    }
                }
                TuiKey::CtrlBackspace | TuiKey::CtrlW | TuiKey::CtrlU => {
                    if let Some(ref mut sb) = self.secret_buffer {
                        sb.zeroize_all();
                        sb.error_message = None;
                    }
                }
                TuiKey::Enter => {
                    if let Some((payload, len)) = self
                        .secret_buffer
                        .as_mut()
                        .and_then(TuiSecretBuffer::take_complete_password)
                    {
                        self.password_submissions.insert(target.clone());
                        return vec![TuiAction::SubmitBitlockerUnlock {
                            target,
                            password: payload,
                            password_len: len,
                        }];
                    }
                }
                TuiKey::Char(ch) if ch.is_ascii() => {
                    if let Some(ref mut sb) = self.secret_buffer {
                        sb.push_ascii_byte(ch as u8);
                    }
                }
                _ => {}
            }
            return Vec::new();
        }

        // BitLocker non-password confirmation/parameter modal mode (`T-14`)
        if self.is_bitlocker_confirm_modal_active() {
            let live_still = self.bitlocker_confirm_modal.as_ref().is_some_and(|modal| {
                active_sid == Some(modal.session_id.as_str())
                    && self.bitlocker_requests.iter().any(|r| {
                        r.request_id == modal.request_id
                            && r.tool_call_id == modal.tool_call_id
                            && r.kind != BitLockerRequestKind::Password
                            && !r.is_expired()
                    })
            });
            if !live_still {
                self.bitlocker_confirm_modal = None;
                return Vec::new();
            }
            match key {
                TuiKey::Left | TuiKey::Up => {
                    self.select_bitlocker_confirm_option(0);
                }
                TuiKey::Right | TuiKey::Down => {
                    self.select_bitlocker_confirm_option(1);
                }
                TuiKey::Tab | TuiKey::ShiftTab => {
                    let next = self
                        .bitlocker_confirm_modal
                        .as_ref()
                        .map_or(0, |m| if m.selected == 0 { 1 } else { 0 });
                    self.select_bitlocker_confirm_option(next);
                }
                TuiKey::Enter => {
                    let selected = self
                        .bitlocker_confirm_modal
                        .as_ref()
                        .map_or(0, |m| m.selected);
                    return if selected == 0 {
                        self.confirm_bitlocker_modal()
                    } else {
                        self.cancel_bitlocker_modal()
                    };
                }
                _ => {}
            }
            return Vec::new();
        }

        // Active popup interception
        if self.popup.is_some() {
            return self.handle_popup_key(
                key,
                snapshot,
                active_session,
                active_sid,
                current_font_size,
            );
        }

        if let TuiKey::BrowseAction { reverse } = key {
            let actions: Vec<_> = self
                .hit_regions
                .iter()
                .filter(|region| {
                    !matches!(
                        region.action,
                        HitAction::FocusEditor | HitAction::SelectPopupItem(_)
                    )
                })
                .map(|region| &region.action)
                .collect();
            let current = self
                .focused_action
                .as_ref()
                .and_then(|current| actions.iter().position(|action| *action == current));
            let next = match (current, reverse) {
                (Some(0) | None, true) => actions.len().saturating_sub(1),
                (Some(index), true) => index - 1,
                (Some(index), false) => (index + 1) % actions.len(),
                (None, false) => 0,
            };
            self.focused_action = actions.get(next).map(|action| (*action).clone());
            return Vec::new();
        }
        if matches!(key, TuiKey::Enter)
            && let Some(action) = self.focused_action.take()
        {
            if self
                .hit_regions
                .iter()
                .any(|region| region.action == action)
            {
                return self.dispatch_hit_action(action);
            }
            return Vec::new();
        }

        // Tab switches focus to pending BitLocker unlock input when no popup is open
        if matches!(key, TuiKey::Tab)
            && let Some(ref bl) = self.pending_bitlocker
        {
            let req_id = bl.request_id.clone();
            self.focus_secret_request(&req_id);
            return Vec::new();
        }

        // Attached queue dock navigation (`Ctrl+Up/Down`) and selected-row actions
        if matches!(
            key,
            TuiKey::CtrlUp | TuiKey::CtrlDown | TuiKey::AltQ | TuiKey::AltUp | TuiKey::AltDown
        ) || self.selected_queue_id.is_some()
        {
            let queue = active_session
                .map(|s| ParsedQueueSnapshot::from_json(s.queue.as_ref()))
                .unwrap_or_default();
            if let Some(ref sel_id) = self.selected_queue_id
                && !queue.items.iter().any(|item| &item.id == sel_id)
            {
                self.selected_queue_id = None;
            }
            if matches!(key, TuiKey::AltQ | TuiKey::Delete | TuiKey::Backspace | TuiKey::CtrlEnter | TuiKey::AltUp | TuiKey::AltDown)
                && let Some(id) = &self.selected_queue_id
                && (active_sid != self.rendered_session_id.as_deref()
                    || !self.hit_regions.iter().any(|hit| matches!(&hit.action, HitAction::SelectQueueItem(visible) if visible == id)))
            {
                return Vec::new();
            }
            match key {
                TuiKey::CtrlUp => {
                    if !queue.items.is_empty() {
                        let next_idx = match self.selected_queue_id.as_deref() {
                            None => queue.items.len() - 1,
                            Some(cur) => queue
                                .items
                                .iter()
                                .position(|i| i.id == cur)
                                .unwrap_or(0)
                                .saturating_sub(1),
                        };
                        self.selected_queue_id = Some(queue.items[next_idx].id.clone());
                    }
                    return Vec::new();
                }
                TuiKey::CtrlDown => {
                    if let Some(cur) = self.selected_queue_id.as_deref() {
                        let pos = queue.items.iter().position(|i| i.id == cur);
                        self.selected_queue_id = pos
                            .and_then(|idx| queue.items.get(idx + 1))
                            .map(|item| item.id.clone());
                    }
                    return Vec::new();
                }
                TuiKey::AltQ => {
                    if self.selected_queue_id.is_some()
                        && (!self.editor.is_empty() || draft_has_images)
                    {
                        return vec![TuiAction::ShowError(
                            "请先处理当前草稿，再取回排队消息。".into(),
                        )];
                    }
                    if let Some(cur) = self.selected_queue_id.as_deref()
                        && let Some(sid) = active_sid
                        && queue.items.iter().any(|i| i.id == cur && !i.is_steering())
                    {
                        let id = cur.to_owned();
                        self.selected_queue_id = None;
                        return vec![TuiAction::QueueItem {
                            session_id: sid.to_owned(),
                            id,
                            version: queue.version,
                            operation: QueueOperation::Edit,
                        }];
                    }
                    return Vec::new();
                }
                TuiKey::Delete | TuiKey::Backspace if self.selected_queue_id.is_some() => {
                    if let Some(cur) = self.selected_queue_id.as_deref()
                        && let Some(sid) = active_sid
                        && queue.items.iter().any(|i| i.id == cur && !i.is_steering())
                    {
                        let id = cur.to_owned();
                        self.selected_queue_id = None;
                        return vec![TuiAction::QueueItem {
                            session_id: sid.to_owned(),
                            id,
                            version: queue.version,
                            operation: QueueOperation::Remove,
                        }];
                    }
                    return Vec::new();
                }
                TuiKey::CtrlEnter if self.selected_queue_id.is_some() => {
                    if let Some(cur) = self.selected_queue_id.as_deref()
                        && let Some(sid) = active_sid
                        && queue
                            .items
                            .iter()
                            .any(|i| i.id == cur && i.status == "pending" && i.delivery == "queue")
                    {
                        let id = cur.to_owned();
                        self.selected_queue_id = None;
                        return vec![TuiAction::QueueItem {
                            session_id: sid.to_owned(),
                            id,
                            version: queue.version,
                            operation: QueueOperation::Steer,
                        }];
                    }
                    return Vec::new();
                }
                TuiKey::AltUp | TuiKey::AltDown if self.selected_queue_id.is_some() => {
                    if let Some(cur) = self.selected_queue_id.as_deref()
                        && let Some(sid) = active_sid
                    {
                        let mut queued_ids = queue.reorderable_ids();
                        if let Some(pos) = queued_ids.iter().position(|id| id == cur) {
                            let target = if matches!(key, TuiKey::AltUp) {
                                pos.checked_sub(1)
                            } else {
                                (pos + 1 < queued_ids.len()).then_some(pos + 1)
                            };
                            if let Some(to) = target {
                                queued_ids.swap(pos, to);
                                return vec![TuiAction::ReorderQueue {
                                    session_id: sid.to_owned(),
                                    version: queue.version,
                                    ordered_ids: queued_ids,
                                }];
                            }
                        }
                    }
                    return Vec::new();
                }
                _ if self.selected_queue_id.is_some() => {
                    // Typing or Enter returns focus cleanly to main composer
                    self.selected_queue_id = None;
                }
                _ => {}
            }
        }

        // Normal editor key handling
        if !matches!(
            key,
            TuiKey::CtrlC | TuiKey::CtrlShiftC | TuiKey::Escape | TuiKey::PageUp | TuiKey::PageDown
        ) && (self.selection.is_some() || self.conv_selection.is_some())
        {
            self.selection = None;
            self.conv_selection = None;
        }
        let mut actions = Vec::new();
        let cursor_before = self.editor.cursor_byte();
        match key {
            TuiKey::ShiftEnter => {
                self.editor.insert_str("\n");
                actions.push(TuiAction::DraftMutated);
            }
            TuiKey::ShiftTab => {
                let draft_model = self
                    .editor
                    .draft_model()
                    .map(|(p, m)| (p.to_owned(), m.to_owned()));
                let supported =
                    resolve_supported_thinking_levels(snapshot, active_sid, draft_model.as_ref());
                if supported.len() <= 1 {
                    return vec![TuiAction::ShowNotice(
                        "当前模型不支持切换思考强度".to_owned(),
                    )];
                }
                let current = self.last_active_thinking.as_str();
                let next_idx = supported
                    .iter()
                    .position(|lv| lv == current)
                    .map_or(0, |i| (i + 1) % supported.len());
                let next_level = supported[next_idx].clone();
                self.last_active_thinking = next_level.clone();
                return vec![TuiAction::SetThinkingLevel(next_level)];
            }
            TuiKey::Enter | TuiKey::CtrlEnter => {
                let steer = matches!(key, TuiKey::CtrlEnter);
                let raw = self.editor.text().trim().to_owned();
                if self.editor.has_compact_token()
                    && !draft_has_images
                    && self.editor.skill_token().is_none()
                {
                    let Some(sid) = active_sid else {
                        return vec![TuiAction::ShowError("当前无活动会话可压缩。".to_owned())];
                    };
                    let instructions = (!raw.is_empty()).then_some(raw);
                    self.editor.clear();
                    return vec![
                        TuiAction::DraftMutated,
                        TuiAction::CompactSession {
                            session_id: sid.to_owned(),
                            instructions,
                        },
                    ];
                }
                if let Some(cmd) = parse_slash_command(&raw) {
                    let previous = self.editor.clone();
                    let mut actions = self.execute_slash_command(
                        cmd,
                        snapshot,
                        active_session,
                        active_sid,
                        current_font_size,
                    );
                    if actions
                        .iter()
                        .any(|action| matches!(action, TuiAction::ShowError(_)))
                    {
                        self.editor = previous;
                        actions.retain(|action| !matches!(action, TuiAction::DraftMutated));
                    } else {
                        if self.editor.skill_token().is_none() {
                            self.editor.set_skill_token(previous.skill_token().cloned());
                        }
                        if !self.editor.has_compact_token() && previous.has_compact_token() {
                            self.editor.set_compact_token(true);
                        }
                    }
                    return actions;
                }
                if !raw.is_empty() || draft_has_images || self.editor.skill_token().is_some() {
                    actions.push(TuiAction::DraftMutated);
                    actions.push(TuiAction::SubmitDraft { steer });
                }
                return actions;
            }
            TuiKey::Backspace => {
                if self.editor.backspace() {
                    actions.push(TuiAction::DraftMutated);
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                }
            }
            TuiKey::CtrlBackspace | TuiKey::CtrlW => {
                if self.editor.delete_word_backward() {
                    actions.push(TuiAction::DraftMutated);
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                }
            }
            TuiKey::CtrlDelete => {
                if self.editor.delete_word_forward() {
                    actions.push(TuiAction::DraftMutated);
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                }
            }
            TuiKey::CtrlU => {
                if self.editor.delete_to_line_start() {
                    actions.push(TuiAction::DraftMutated);
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                }
            }
            TuiKey::CtrlK => {
                if self.editor.delete_to_line_end() {
                    actions.push(TuiAction::DraftMutated);
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                }
            }
            TuiKey::CtrlA => {
                self.editor.select_all();
            }
            TuiKey::CtrlHome => self.editor.move_doc_start(),
            TuiKey::CtrlEnd => self.editor.move_doc_end(),
            TuiKey::CtrlLeft => self.editor.move_word_left(),
            TuiKey::CtrlRight => self.editor.move_word_right(),
            TuiKey::Delete => {
                if self.editor.delete_forward() {
                    actions.push(TuiAction::DraftMutated);
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                }
            }
            TuiKey::Left => self.editor.move_left(),
            TuiKey::Right => self.editor.move_right(),
            TuiKey::Home => self.editor.move_home(),
            TuiKey::End => self.editor.move_end(),
            TuiKey::Up => {
                if !self.editor.move_visual_row_with_prefix(
                    self.last_editor_wrap_width,
                    &self.last_editor_inline_prefix,
                    false,
                ) {
                    if self.editor.is_empty() {
                        self.scroll_lines(-3);
                    } else {
                        self.editor.move_home();
                    }
                }
            }
            TuiKey::Down => {
                if !self.editor.move_visual_row_with_prefix(
                    self.last_editor_wrap_width,
                    &self.last_editor_inline_prefix,
                    true,
                ) {
                    if self.editor.is_empty() {
                        self.scroll_lines(3);
                    } else {
                        self.editor.move_end();
                    }
                }
            }
            TuiKey::Char(ch) => {
                let mut buf = [0u8; 4];
                self.editor.insert_str(ch.encode_utf8(&mut buf));
                actions.push(TuiAction::DraftMutated);
                self.refresh_inline_completion(snapshot, active_sid, &mut actions);
            }
            _ => {}
        }
        if self.editor.cursor_byte() != cursor_before
            && !actions
                .iter()
                .any(|action| matches!(action, TuiAction::DraftMutated))
        {
            actions.push(TuiAction::DraftMutated);
            self.refresh_inline_completion(snapshot, active_sid, &mut actions);
        }
        actions
    }

    fn handle_popup_key(
        &mut self,
        key: TuiKey,
        snapshot: &ClientSnapshot,
        active_session: Option<&SessionViewSnapshot>,
        active_sid: Option<&str>,
        current_font_size: u16,
    ) -> Vec<TuiAction> {
        match key {
            TuiKey::Up => {
                if let Some(ref mut p) = self.popup {
                    p.move_selection(-1);
                }
                return Vec::new();
            }
            TuiKey::Down => {
                if let Some(ref mut p) = self.popup {
                    p.move_selection(1);
                }
                return Vec::new();
            }
            TuiKey::Tab => {
                return self.confirm_popup(active_sid);
            }
            TuiKey::Enter => {
                if let Some(TuiPopup::SlashCompletion {
                    replace_start,
                    replace_end,
                    ref items,
                    selected,
                }) = self.popup
                    && replace_start == 0
                    && replace_end == self.editor.text().len()
                    && let Some(spec) = items.get(selected).copied()
                    && !spec.command.starts_with("/skill:")
                    && (!spec.usage.contains('<') || self.editor.text().trim() == spec.command)
                    && let Some(cmd) = parse_slash_command(spec.command)
                {
                    self.popup = None;
                    let previous = self.editor.clone();
                    let mut actions = self.execute_slash_command(
                        cmd,
                        snapshot,
                        active_session,
                        active_sid,
                        current_font_size,
                    );
                    if actions
                        .iter()
                        .any(|action| matches!(action, TuiAction::ShowError(_)))
                    {
                        self.editor = previous;
                        actions.retain(|action| !matches!(action, TuiAction::DraftMutated));
                    } else {
                        if self.editor.skill_token().is_none() {
                            self.editor.set_skill_token(previous.skill_token().cloned());
                        }
                        if !self.editor.has_compact_token() && previous.has_compact_token() {
                            self.editor.set_compact_token(true);
                        }
                    }
                    return actions;
                }
                return self.confirm_popup(active_sid);
            }
            TuiKey::CtrlBackspace | TuiKey::CtrlW => {
                let mut actions = Vec::new();
                match self.popup {
                    Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. }) => {
                        if self.editor.delete_word_backward() {
                            actions.push(TuiAction::DraftMutated);
                            self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                        }
                    }
                    Some(TuiPopup::ResumeSession {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        let cut = crate::editor::prev_word_boundary(query, query.len());
                        query.truncate(cut);
                        *items = filter_sessions(&snapshot.sessions, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::SelectModel {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        let cut = crate::editor::prev_word_boundary(query, query.len());
                        query.truncate(cut);
                        *items = filter_models(snapshot, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::RenameSession {
                        ref mut draft_title,
                    }) => {
                        let cut = crate::editor::prev_word_boundary(draft_title, draft_title.len());
                        draft_title.truncate(cut);
                    }
                    _ => {}
                }
                return actions;
            }
            TuiKey::CtrlU => {
                let mut actions = Vec::new();
                match self.popup {
                    Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. }) => {
                        if self.editor.delete_to_line_start() {
                            actions.push(TuiAction::DraftMutated);
                            self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                        }
                    }
                    Some(TuiPopup::ResumeSession {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.clear();
                        *items = filter_sessions(&snapshot.sessions, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::SelectModel {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.clear();
                        *items = filter_models(snapshot, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::RenameSession {
                        ref mut draft_title,
                    }) => {
                        draft_title.clear();
                    }
                    _ => {}
                }
                return actions;
            }
            TuiKey::CtrlK | TuiKey::CtrlDelete
                if matches!(
                    self.popup,
                    Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. })
                ) =>
            {
                let mut actions = Vec::new();
                let mutated = match key {
                    TuiKey::CtrlK => self.editor.delete_to_line_end(),
                    TuiKey::CtrlDelete => self.editor.delete_word_forward(),
                    _ => false,
                };
                if mutated {
                    actions.push(TuiAction::DraftMutated);
                    self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                }
                return actions;
            }
            TuiKey::CtrlA => {
                match self.popup {
                    Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. }) => {
                        self.editor.select_all();
                    }
                    Some(TuiPopup::ResumeSession {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.clear();
                        *items = filter_sessions(&snapshot.sessions, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::SelectModel {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.clear();
                        *items = filter_models(snapshot, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::RenameSession {
                        ref mut draft_title,
                    }) => {
                        draft_title.clear();
                    }
                    _ => {}
                }
                return Vec::new();
            }
            TuiKey::Backspace => {
                let mut actions = Vec::new();
                match self.popup {
                    Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. }) => {
                        if self.editor.backspace() {
                            actions.push(TuiAction::DraftMutated);
                            self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                        }
                    }
                    Some(TuiPopup::ResumeSession {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.pop();
                        *items = filter_sessions(&snapshot.sessions, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::SelectModel {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.pop();
                        *items = filter_models(snapshot, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::RenameSession {
                        ref mut draft_title,
                    }) => {
                        draft_title.pop();
                    }
                    _ => {}
                }
                return actions;
            }
            TuiKey::Delete
            | TuiKey::Left
            | TuiKey::Right
            | TuiKey::CtrlLeft
            | TuiKey::CtrlRight
            | TuiKey::Home
            | TuiKey::End
            | TuiKey::CtrlHome
            | TuiKey::CtrlEnd
                if matches!(
                    self.popup,
                    Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. })
                ) =>
            {
                let mut actions = Vec::new();
                let mutated = match key {
                    TuiKey::Delete => self.editor.delete_forward(),
                    TuiKey::Left => {
                        self.editor.move_left();
                        false
                    }
                    TuiKey::Right => {
                        self.editor.move_right();
                        false
                    }
                    TuiKey::CtrlLeft => {
                        self.editor.move_word_left();
                        false
                    }
                    TuiKey::CtrlRight => {
                        self.editor.move_word_right();
                        false
                    }
                    TuiKey::Home => {
                        self.editor.move_home();
                        false
                    }
                    TuiKey::End => {
                        self.editor.move_end();
                        false
                    }
                    TuiKey::CtrlHome => {
                        self.editor.move_doc_start();
                        false
                    }
                    TuiKey::CtrlEnd => {
                        self.editor.move_doc_end();
                        false
                    }
                    _ => false,
                };
                if mutated {
                    actions.push(TuiAction::DraftMutated);
                }
                self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                return actions;
            }
            TuiKey::Char(ch) => {
                let mut actions = Vec::new();
                match self.popup {
                    Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. }) => {
                        let mut buf = [0u8; 4];
                        self.editor.insert_str(ch.encode_utf8(&mut buf));
                        actions.push(TuiAction::DraftMutated);
                        self.refresh_inline_completion(snapshot, active_sid, &mut actions);
                    }
                    Some(TuiPopup::ResumeSession {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.push(ch);
                        *items = filter_sessions(&snapshot.sessions, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::SelectModel {
                        ref mut query,
                        ref mut items,
                        ref mut selected,
                    }) => {
                        query.push(ch);
                        *items = filter_models(snapshot, query);
                        *selected = 0;
                    }
                    Some(TuiPopup::RenameSession {
                        ref mut draft_title,
                    }) => {
                        draft_title.push(ch);
                    }
                    _ => {}
                }
                return actions;
            }
            _ => {}
        }
        Vec::new()
    }

    fn confirm_popup(&mut self, active_sid: Option<&str>) -> Vec<TuiAction> {
        let is_below_completion = matches!(
            self.popup,
            Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. })
        );
        if is_below_completion {
            if self.last_completion_rect.height < 2 {
                return vec![TuiAction::ShowNotice(
                    "终端区域太小，请放大窗口后再确认。".to_owned(),
                )];
            }
        } else if !popup_fits(self.last_conv_rect)
            || self
                .popup
                .as_ref()
                .and_then(popup_confirmation_text)
                .is_some_and(|message| {
                    confirmation_rows(&message, self.last_conv_rect).len()
                        > usize::from(self.last_conv_rect.height.min(12).saturating_sub(2))
                })
        {
            return vec![TuiAction::ShowNotice(
                "终端区域太小，请放大窗口后再确认。".to_owned(),
            )];
        }
        let Some(popup) = self.popup.take() else {
            return Vec::new();
        };
        match popup {
            TuiPopup::SlashCompletion {
                replace_start,
                replace_end,
                items,
                selected,
            } => {
                if let Some(spec) = items.get(selected) {
                    if spec.command.starts_with("/skill:") {
                        self.editor
                            .replace_byte_range(replace_start, replace_end, "");
                        self.editor.set_skill_token(Some(InlineToken::Command {
                            raw: spec.command.to_owned(),
                            name: spec.command.to_owned(),
                        }));
                    } else {
                        self.editor.replace_byte_range(
                            replace_start,
                            replace_end,
                            &format!("{} ", spec.command),
                        );
                    }
                    return vec![TuiAction::DraftMutated];
                }
            }
            TuiPopup::FileCompletion {
                replace_start,
                replace_end,
                items,
                selected,
                ..
            } => {
                if let Some(path) = items.get(selected) {
                    // Keep `@path` inline in `draft.text` so `OutboxItem::from_draft` never drops FileRef.
                    self.editor.replace_byte_range(
                        replace_start,
                        replace_end,
                        &format!("@{path} "),
                    );
                    return vec![TuiAction::DraftMutated];
                }
            }
            TuiPopup::ResumeSession {
                items, selected, ..
            } => {
                if let Some(sess) = items.get(selected) {
                    return vec![TuiAction::SwitchSession(sess.id.clone())];
                }
            }
            TuiPopup::SelectModel {
                items, selected, ..
            } => {
                if let Some(m) = items.get(selected) {
                    if active_sid.is_none() {
                        self.editor
                            .set_draft_model(Some((m.provider.clone(), m.id.clone())));
                    }
                    return vec![TuiAction::SelectModel {
                        provider: m.provider.clone(),
                        model_id: m.id.clone(),
                    }];
                }
            }
            TuiPopup::SelectThinking { levels, selected } => {
                if let Some(lv) = levels.get(selected) {
                    return vec![TuiAction::SetThinkingLevel(lv.clone())];
                }
            }
            TuiPopup::LogoutProvider {
                items,
                selected,
                confirming,
            } => {
                if let Some(prov) = confirming {
                    return vec![TuiAction::LogoutProvider(prov.id)];
                }
                if let Some(prov) = items.get(selected).cloned() {
                    self.popup = Some(TuiPopup::LogoutProvider {
                        items,
                        selected,
                        confirming: Some(Box::new(prov)),
                    });
                }
            }
            TuiPopup::RenameSession { draft_title } => {
                let title = draft_title.trim().to_owned();
                if title.is_empty() {
                    return vec![TuiAction::ShowError("会话标题不能为空。".to_owned())];
                }
                if let Some(sid) = active_sid {
                    return vec![TuiAction::RenameSession {
                        session_id: sid.to_owned(),
                        name: title,
                    }];
                }
            }
            TuiPopup::ConfirmOutboxDestructive {
                session_id,
                client_message_id,
                is_edit,
                expected_draft_revision,
                ..
            } => {
                return if is_edit {
                    vec![TuiAction::OutboxEdit {
                        session_id,
                        client_message_id,
                        expected_draft_revision,
                    }]
                } else {
                    vec![TuiAction::OutboxRemove {
                        session_id,
                        client_message_id,
                    }]
                };
            }
        }
        Vec::new()
    }

    pub fn refresh_inline_completion(
        &mut self,
        snapshot: &ClientSnapshot,
        active_sid: Option<&str>,
        actions: &mut Vec<TuiAction>,
    ) {
        if let Some((start, end, q)) = self.editor.active_slash_query() {
            let mut items = filter_slash_commands(&q);
            if !snapshot.commands.iter().any(|name| name == "/skill:pwsh") {
                items.retain(|item| item.command != "/skill:pwsh");
            }
            if items.is_empty() {
                self.popup = None;
            } else {
                self.popup = Some(TuiPopup::SlashCompletion {
                    replace_start: start,
                    replace_end: end,
                    items,
                    selected: 0,
                });
            }
            return;
        }
        if let Some((start, end, q)) = self.editor.active_file_query() {
            self.bump_local_rev();
            let request_id = self.local_state_rev;
            self.popup = Some(TuiPopup::FileCompletion {
                request_id,
                replace_start: start,
                replace_end: end,
                query: q.clone(),
                items: Vec::new(),
                selected: 0,
            });
            actions.push(TuiAction::RequestFileCompletion {
                request_id,
                session_id: active_sid.map(str::to_owned),
                query: q,
            });
            return;
        }
        let _ = snapshot;
        if matches!(
            self.popup,
            Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. })
        ) {
            self.popup = None;
        }
    }

    fn execute_slash_command(
        &mut self,
        cmd: ParsedSlashCommand,
        snapshot: &ClientSnapshot,
        active_session: Option<&SessionViewSnapshot>,
        active_sid: Option<&str>,
        current_font_size: u16,
    ) -> Vec<TuiAction> {
        match cmd {
            ParsedSlashCommand::New => {
                self.editor.clear();
                self.reset_branding_clock();
                vec![TuiAction::DraftMutated, TuiAction::NewSession]
            }
            ParsedSlashCommand::Resume(q) => {
                self.editor.clear();
                let items = filter_sessions(&snapshot.sessions, &q);
                self.popup = Some(TuiPopup::ResumeSession {
                    query: q,
                    items,
                    selected: 0,
                });
                vec![TuiAction::DraftMutated]
            }
            ParsedSlashCommand::Name(arg) => {
                self.editor.clear();
                let Some(sid) = active_sid else {
                    return vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowError("请先发送首条消息创建会话后再重命名。".to_owned()),
                    ];
                };
                if let Some(name) = arg {
                    vec![
                        TuiAction::DraftMutated,
                        TuiAction::RenameSession {
                            session_id: sid.to_owned(),
                            name,
                        },
                    ]
                } else {
                    let cur_title = snapshot
                        .sessions
                        .iter()
                        .find(|s| s.id == sid)
                        .map(|s| s.title.clone())
                        .unwrap_or_default();
                    self.popup = Some(TuiPopup::RenameSession {
                        draft_title: cur_title,
                    });
                    vec![TuiAction::DraftMutated]
                }
            }
            ParsedSlashCommand::Compact(instructions) => {
                self.editor.clear();
                let Some(sid) = active_sid else {
                    return vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowError("当前无活动会话可压缩。".to_owned()),
                    ];
                };
                vec![
                    TuiAction::DraftMutated,
                    TuiAction::CompactSession {
                        session_id: sid.to_owned(),
                        instructions,
                    },
                ]
            }
            ParsedSlashCommand::Context => {
                self.editor.clear();
                let active_session = active_sid.and_then(|sid| snapshot.loaded_sessions.get(sid));
                let cols = if self.last_conv_rect.width > 0 {
                    usize::from(self.last_conv_rect.width)
                } else {
                    80
                };
                let model_max_tokens = snapshot.models.as_ref().and_then(|m| {
                    m.selected
                        .as_ref()
                        .or(m.default_model.as_ref())
                        .and_then(|model| model.max_tokens)
                });
                let readout =
                    build_context_readout(active_session.map(|v| &**v), model_max_tokens, cols);
                let notice = readout.to_plain_text();
                let notice_idx = self.local_notices.len();
                self.local_notices.push(notice);
                self.context_notice_readouts.insert(notice_idx, readout);
                self.local_rev = self.local_rev.wrapping_add(1);
                self.scroll_mode = TuiScrollMode::FollowBottom;
                self.scroll_sub_row = 0.0;
                vec![TuiAction::DraftMutated]
            }
            ParsedSlashCommand::Fork => {
                self.editor.clear();
                let Some(sid) = active_sid else {
                    return vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowError("当前无活动会话可派生分支。".to_owned()),
                    ];
                };
                if active_session.is_some_and(|s| s.running) {
                    return vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowError("当前会话正在运行，请结束后再派生。".to_owned()),
                    ];
                }
                vec![
                    TuiAction::DraftMutated,
                    TuiAction::ForkSession {
                        session_id: sid.to_owned(),
                    },
                ]
            }
            ParsedSlashCommand::Tree => {
                let Some(sid) = active_sid else {
                    return vec![TuiAction::ShowError(
                        "当前没有可查看分支树的会话。".to_owned(),
                    )];
                };
                self.editor.clear();
                self.popup = None;
                self.last_popup_rect = None;
                self.selected_queue_id = None;
                self.tree_load_seq = self.tree_load_seq.wrapping_add(1);
                let seq = self.tree_load_seq;
                self.tree_panel = Some(TuiTreePanel::new_loading_with_seq(sid.to_owned(), seq));
                vec![
                    TuiAction::DraftMutated,
                    TuiAction::LoadSessionTree {
                        session_id: sid.to_owned(),
                    },
                ]
            }
            ParsedSlashCommand::Export => {
                if active_sid.is_none() {
                    return vec![TuiAction::ShowError("当前没有可导出的会话。".to_owned())];
                }
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::NavigateExport]
            }
            ParsedSlashCommand::Model(q) => {
                let draft_model = self
                    .editor
                    .draft_model()
                    .map(|(p, m)| (p.to_owned(), m.to_owned()));
                self.editor.clear();
                let items = filter_models(snapshot, &q);
                let active_pair: Option<(String, String)> = if active_sid.is_none() {
                    draft_model.or_else(|| {
                        snapshot.models.as_ref().and_then(|ms| {
                            ms.default_model
                                .as_ref()
                                .or(ms.selected.as_ref())
                                .map(|m| (m.provider.clone(), m.id.clone()))
                        })
                    })
                } else {
                    snapshot.models.as_ref().and_then(|ms| {
                        ms.selected
                            .as_ref()
                            .or(ms.default_model.as_ref())
                            .map(|m| (m.provider.clone(), m.id.clone()))
                    })
                };
                let selected = active_pair
                    .as_ref()
                    .and_then(|(ap, am)| {
                        items.iter().position(|m| m.provider == *ap && m.id == *am)
                    })
                    .unwrap_or(0);
                self.popup = Some(TuiPopup::SelectModel {
                    query: q,
                    items,
                    selected,
                });
                vec![TuiAction::DraftMutated]
            }
            ParsedSlashCommand::Thinking(arg) => {
                let draft_model = self
                    .editor
                    .draft_model()
                    .map(|(p, m)| (p.to_owned(), m.to_owned()));
                self.editor.clear();
                let supported: Vec<String> = snapshot
                    .models
                    .as_ref()
                    .map(|m| {
                        let target_model = if active_sid.is_none() {
                            if let Some((ref prov, ref mid)) = draft_model {
                                m.models
                                    .iter()
                                    .chain(&m.catalog)
                                    .find(|model| &model.provider == prov && &model.id == mid)
                                    .or(m.default_model.as_ref())
                                    .or(m.selected.as_ref())
                            } else {
                                m.default_model.as_ref().or(m.selected.as_ref())
                            }
                        } else {
                            m.selected.as_ref().or(m.default_model.as_ref())
                        };
                        if let Some(model) = target_model {
                            if !model.thinking_levels.is_empty() {
                                return model.thinking_levels.clone();
                            }
                            if !model.reasoning {
                                return vec!["off".to_owned()];
                            }
                        }
                        if !m.thinking_levels.is_empty() {
                            m.thinking_levels.clone()
                        } else {
                            ALL_THINKING_LEVELS
                                .iter()
                                .map(|s| (*s).to_owned())
                                .collect()
                        }
                    })
                    .unwrap_or_else(|| {
                        ALL_THINKING_LEVELS
                            .iter()
                            .map(|s| (*s).to_owned())
                            .collect()
                    });
                if let Some(level) = arg {
                    if !ALL_THINKING_LEVELS.contains(&level.as_str()) {
                        return vec![
                            TuiAction::DraftMutated,
                            TuiAction::ShowError(format!(
                                "不支持的思考强度：{level}。可选值：{}",
                                ALL_THINKING_LEVELS.join(" / ")
                            )),
                        ];
                    }
                    vec![TuiAction::DraftMutated, TuiAction::SetThinkingLevel(level)]
                } else {
                    let active_think = if !self.last_active_thinking.is_empty() {
                        Some(self.last_active_thinking.as_str())
                    } else {
                        snapshot.models.as_ref().and_then(|m| {
                            let sel = if active_sid.is_none() {
                                m.default_model.as_ref().or(m.selected.as_ref())
                            } else {
                                m.selected.as_ref().or(m.default_model.as_ref())
                            };
                            sel.and_then(|s| s.thinking_level.as_deref())
                        })
                    };
                    let selected = active_think
                        .and_then(|cur| supported.iter().position(|lv| lv == cur))
                        .unwrap_or(0);
                    self.popup = Some(TuiPopup::SelectThinking {
                        levels: supported,
                        selected,
                    });
                    vec![TuiAction::DraftMutated]
                }
            }
            ParsedSlashCommand::ScopedModels => {
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::NavigateScopedModels]
            }
            ParsedSlashCommand::Login(provider) => {
                if let Some(ref id) = provider
                    && !snapshot.auth_providers.as_ref().is_some_and(|providers| {
                        providers.iter().any(|p| p.id.eq_ignore_ascii_case(id))
                    })
                {
                    return vec![TuiAction::ShowError(format!("未找到提供商：{id}。"))];
                }
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::NavigateLogin(provider)]
            }
            ParsedSlashCommand::Logout(provider) => {
                self.editor.clear();
                let configured: Vec<_> = snapshot
                    .auth_providers
                    .as_deref()
                    .map_or(&[][..], |v| v.as_slice())
                    .iter()
                    .filter(|p| p.configured == Some(true))
                    .cloned()
                    .collect();
                if let Some(p_id) = provider {
                    if let Some(found) = configured
                        .iter()
                        .find(|p| p.id.eq_ignore_ascii_case(&p_id))
                        .cloned()
                    {
                        self.popup = Some(TuiPopup::LogoutProvider {
                            items: configured,
                            selected: 0,
                            confirming: Some(Box::new(found)),
                        });
                    } else {
                        return vec![
                            TuiAction::DraftMutated,
                            TuiAction::ShowError(format!("未找到已登录的提供商：{p_id}。")),
                        ];
                    }
                } else if configured.is_empty() {
                    return vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowNotice("当前没有已登录的提供商。".to_owned()),
                    ];
                } else {
                    self.popup = Some(TuiPopup::LogoutProvider {
                        items: configured,
                        selected: 0,
                        confirming: None,
                    });
                }
                vec![TuiAction::DraftMutated]
            }
            ParsedSlashCommand::Shell => {
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::OpenPwshShell]
            }
            ParsedSlashCommand::ShellInvalid(_) => {
                self.editor.clear();
                vec![
                    TuiAction::DraftMutated,
                    TuiAction::ShowError(
                        "`/shell` 不接受参数，请直接输入 `/shell` 打开内置 Pwsh 7 终端。"
                            .to_owned(),
                    ),
                ]
            }
            ParsedSlashCommand::Web => {
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::OpenWeb]
            }
            ParsedSlashCommand::Gui => {
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::SwitchToGui]
            }
            ParsedSlashCommand::Theme(mode) => {
                self.editor.clear();
                match mode {
                    Some(m) => vec![TuiAction::DraftMutated, TuiAction::UpdateTheme(m)],
                    None => {
                        let cur = match snapshot.tui_settings.theme {
                            ThemeModeDto::Light => "light",
                            ThemeModeDto::Dark => "dark",
                            ThemeModeDto::System => "system",
                        };
                        vec![
                            TuiAction::DraftMutated,
                            TuiAction::ShowNotice(format!(
                                "当前终端主题：{cur}。使用 /theme light|dark|system 切换。"
                            )),
                        ]
                    }
                }
            }
            ParsedSlashCommand::ThemeInvalid(bad) => {
                self.editor.clear();
                vec![
                    TuiAction::DraftMutated,
                    TuiAction::ShowError(format!(
                        "不支持的主题参数：{bad}。可选值：light / dark / system。"
                    )),
                ]
            }
            ParsedSlashCommand::Font(arg) => {
                self.editor.clear();
                match arg {
                    FontCommandArg::Show => vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowNotice(format!(
                            "当前终端字号：{current_font_size}px（范围 {MIN_TUI_FONT_SIZE}–{MAX_TUI_FONT_SIZE}px）。"
                        )),
                    ],
                    FontCommandArg::Increase => vec![
                        TuiAction::DraftMutated,
                        TuiAction::UpdateFontSize((current_font_size + 1).min(MAX_TUI_FONT_SIZE)),
                    ],
                    FontCommandArg::Decrease => vec![
                        TuiAction::DraftMutated,
                        TuiAction::UpdateFontSize(
                            current_font_size.saturating_sub(1).max(MIN_TUI_FONT_SIZE),
                        ),
                    ],
                    FontCommandArg::Reset => {
                        vec![
                            TuiAction::DraftMutated,
                            TuiAction::UpdateFontSize(DEFAULT_TUI_FONT_SIZE),
                        ]
                    }
                    FontCommandArg::Set(sz) => {
                        vec![TuiAction::DraftMutated, TuiAction::UpdateFontSize(sz)]
                    }
                    FontCommandArg::Invalid(bad) => vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowError(format!(
                            "无效字号参数：{bad}。允许 {MIN_TUI_FONT_SIZE}–{MAX_TUI_FONT_SIZE}、+、- 或 reset。"
                        )),
                    ],
                }
            }
            ParsedSlashCommand::ClearImages => {
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::ClearDraftImages]
            }
            ParsedSlashCommand::Help => {
                self.editor.clear();
                self.local_notices.push(build_help_text());
                self.local_rev = self.local_rev.wrapping_add(1);
                self.scroll_mode = TuiScrollMode::FollowBottom;
                self.scroll_sub_row = 0.0;
                vec![TuiAction::DraftMutated]
            }
            ParsedSlashCommand::Skill { name, rest } => {
                let raw_cmd = format!("/skill:{name}");
                self.editor.set_skill_token(Some(InlineToken::Command {
                    raw: raw_cmd.clone(),
                    name: raw_cmd,
                }));
                self.editor.set_text_and_cursor_char(rest, 0);
                vec![
                    TuiAction::DraftMutated,
                    TuiAction::SubmitDraft { steer: false },
                ]
            }
            ParsedSlashCommand::Unknown(bad) => {
                self.editor.clear();
                vec![
                    TuiAction::DraftMutated,
                    TuiAction::ShowError(format!("未知命令：{bad}。输入 /help 查看可用命令。")),
                ]
            }
        }
    }

    /// Synchronously resizes the in-memory `Ratatui` backend and renders one full frame.
    /// Designed to be called inside GPUI `Element::prepaint` without mutating GPUI entities.
    pub fn resize_and_render(&mut self, cols: u16, rows: u16, ctx: &TuiRenderContext<'_>) {
        let w = cols.max(MIN_TUI_COLS);
        let h = rows.max(MIN_TUI_ROWS);
        if self.last_rendered_grid != (w, h)
            || self.last_rendered_font_size != ctx.font_size
            || self.popup.is_some()
        {
            self.selection = None;
            self.conv_selection = None;
        }
        self.last_rendered_grid = (w, h);
        self.last_rendered_font_size = ctx.font_size;
        self.terminal.backend_mut().resize(w, h);
        // Track the last persisted visible entry in `session.entries` rather than raw `leaf_id`:
        // server-side custom entries (`cst-web-tool-execution` / `cst-web-work-duration`) advance
        // `leaf_id` without appearing in `entries`, which would otherwise trigger false branch
        // resets (wiping folds, scroll position, and layout cache) on every tool call.
        let visible_tip = ctx.active_session.and_then(|session| {
            session.entries.iter().rev().find_map(|entry| {
                entry
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|id| !id.is_empty() && !id.starts_with("stream-"))
            })
        });
        if let Some(prev_tip) = self.last_branch_tip.as_deref()
            && Some(prev_tip) != visible_tip
            && ctx.active_session.is_some_and(|session| {
                !session.entries.is_empty()
                    && !session.entries.iter().any(|entry| {
                        entry.get("id").and_then(serde_json::Value::as_str) == Some(prev_tip)
                    })
            })
        {
            self.reset_session_surface();
            self.block_layout_cache.branch_changed();
        }
        self.last_branch_tip = visible_tip.map(str::to_owned);
        self.rendered_session_id = ctx.active_session_id.map(str::to_owned);
        self.bitlocker_requests =
            pending_bitlocker_requests(ctx.active_session.and_then(|s| s.bitlocker.as_ref()))
                .collect();
        if self.secret_target.is_some()
            && !self.secret_target_is_live(ctx.snapshot, ctx.active_session_id)
        {
            self.zeroize_secret_input();
        }
        self.password_submissions.retain(|target| {
            !ctx.snapshot
                .loaded_sessions
                .contains_key(&target.session_id)
                || target.is_live(ctx.snapshot)
        });
        self.sync_ime_target();
        let palette = TuiPalette::for_mode(ctx.resolved_theme);
        let width_usize = w as usize;

        // Resolve active model & thinking display labels (respecting blank-session draft overrides)
        let (model_provider, model_id, thinking_level) = resolve_active_model_labels(ctx);
        self.last_active_model = (model_provider.clone(), model_id.clone());
        self.last_active_thinking = thinking_level.clone();
        let model_full = if model_provider.is_empty() {
            model_id.clone()
        } else {
            format!("{model_provider}/{model_id}")
        };

        // Reconcile optimistic sent echo so the first message never flickers between
        // synchronous draft clear, outbox accept, and SSE entry arrival.
        if let Some(ref mut echo) = self.pending_sent_echo {
            if echo.session_id.is_none()
                && let Some(sid) = ctx.active_session_id
            {
                echo.session_id = Some(sid.to_owned());
            }
            let cur_user_count = count_session_user_messages(ctx.active_session);
            let wrong_session = echo.session_id.is_some()
                && ctx.active_session_id.is_some()
                && echo.session_id.as_deref() != ctx.active_session_id;
            let expired = echo.started_at.elapsed() > std::time::Duration::from_secs(12);
            if cur_user_count > echo.base_user_count || wrong_session || expired {
                self.pending_sent_echo = None;
            }
        }
        let active_pending_echo = self.pending_sent_echo.as_ref().map(|e| PendingUserEcho {
            text: e.text.clone(),
            accepted: e.accepted,
        });

        // 1. Rebuild wrapped conversation lines only when cache key changes or branding is animating
        let session_rev = ctx.active_session.map(|s| s.revision).unwrap_or(0);
        let compacting = ctx.active_session.is_some_and(|s| s.compacting);
        let has_sending_outbox = ctx.outbox_items.iter().any(|item| {
            matches!(
                item.state,
                OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending
            )
        });
        let has_messages = !ctx.outbox_items.is_empty()
            || active_pending_echo.is_some()
            || ctx.active_session.is_some_and(|s| {
                !s.entries.is_empty()
                    || !s.messages.is_empty()
                    || s.streaming_assistant.is_some()
                    || !s.active_tools.is_empty()
                    || s.compacting
            });
        let branding_anim =
            self.is_branding_animating(has_messages, ctx.animations_frozen || !ctx.focused);
        let is_running_anim = !ctx.animations_frozen
            && (compacting
                || has_sending_outbox
                || active_pending_echo.is_some()
                || self
                    .tree_panel
                    .as_ref()
                    .is_some_and(|p| p.loading || p.is_navigating())
                || ctx
                    .active_session
                    .is_some_and(|s| s.running || !s.active_tools.is_empty()));
        let spinner_frame = if is_running_anim {
            ((self.branding_started_at.elapsed().as_millis() / 80) % 10) as usize
        } else {
            0
        };
        if self
            .copied_feedback
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= COPIED_FEEDBACK_DURATION)
        {
            self.copied_feedback = None;
        }
        let active_copied_key = self.active_copied_key().map(str::to_owned);
        let outbox_fp = fingerprint_outbox(ctx.outbox_items);
        let secret_len = self.secret_buffer.as_ref().map(|s| s.len()).unwrap_or(0);
        let next_key = ConvCacheKey {
            width: width_usize,
            theme: ctx.resolved_theme,
            session_id: ctx.active_session_id.map(str::to_owned),
            session_rev,
            outbox_len: ctx.outbox_items.len(),
            outbox_fingerprint: outbox_fp,
            pending_echo: active_pending_echo.clone(),
            exported_runbook_rev: self.exported_runbook_rev,
            fold_rev: self.fold_rev,
            local_rev: self.local_rev,
            active_copied_key: active_copied_key.clone(),
            secret_len,
            secret_focused: self.secret_focused,
            branding_animated: branding_anim,
            compacting,
            model_label: model_full.clone(),
            thinking_label: thinking_level.clone(),
            cwd: ctx.cwd.to_owned(),
        };

        let conv_rebuilt = branding_anim || self.cached_conv_key.as_ref() != Some(&next_key);
        if conv_rebuilt {
            let elapsed_secs =
                branding_anim.then(|| self.branding_started_at.elapsed().as_secs_f32());
            let build_out = build_with_cache(
                &ConversationBuildInput {
                    width: width_usize,
                    palette,
                    branding: BrandingHeaderInput {
                        version: &ctx.snapshot.version,
                        model_label: if model_full.is_empty() {
                            "未选择模型"
                        } else {
                            &model_full
                        },
                        thinking_label: &thinking_level,
                        cwd: ctx.cwd,
                        elapsed_secs,
                    },
                    session: ctx.active_session,
                    outbox_items: ctx.outbox_items,
                    pending_echo: active_pending_echo.as_ref(),
                    exported_runbooks: &self.exported_runbooks,
                    active_copied_key: active_copied_key.as_deref(),
                    expanded_folds: &self.expanded_folds,
                    collapsed_active_folds: &self.collapsed_active_folds,
                    local_notices: &self.local_notices,
                    secret_buffer: self.secret_buffer.as_ref(),
                    secret_focused: self.secret_focused,
                    spinner_frame,
                },
                Some(&mut self.block_layout_cache),
                &self.context_notice_readouts,
            );
            self.cached_conv_lines = build_out.lines;
            self.conv_row_raster_cache.clear();
            self.rebuild_conv_line_offsets();
            self.pending_bitlocker = build_out.pending_bitlocker;
            self.cached_conv_key = Some(next_key);
        }

        // Synchronize unified Level 2 BitLocker confirm/parameter modal (`T-14`):
        // prune dismissed IDs, drop stale modals, and auto-present fresh non-password prompts.
        self.dismissed_bitlocker_modals.retain(|id| {
            self.bitlocker_requests
                .iter()
                .any(|r| r.request_id == *id && !r.is_expired())
        });
        let confirm_still_live = self.bitlocker_confirm_modal.as_ref().is_some_and(|modal| {
            ctx.active_session_id == Some(modal.session_id.as_str())
                && self.bitlocker_requests.iter().any(|r| {
                    r.request_id == modal.request_id
                        && r.tool_call_id == modal.tool_call_id
                        && r.kind != BitLockerRequestKind::Password
                        && !r.is_expired()
                })
        });
        if !confirm_still_live {
            self.bitlocker_confirm_modal = None;
        }
        if !self.is_bitlocker_modal_active()
            && self.tree_panel.is_none()
            && self.popup.is_none()
            && let Some(sid) = ctx.active_session_id
            && let Some(ref req) = self.pending_bitlocker
            && req.kind != BitLockerRequestKind::Password
            && !req.is_expired()
            && !self.dismissed_bitlocker_modals.contains(&req.request_id)
        {
            self.bitlocker_confirm_modal = Some(BitlockerConfirmModalState {
                session_id: sid.to_owned(),
                tool_call_id: req.tool_call_id.clone(),
                request_id: req.request_id.clone(),
                selected: 0,
            });
        }

        // 2. Measure attached queue dock, editor & below-composer completion slot
        let visible_queue = ctx
            .active_session
            .map(|s| {
                ParsedQueueSnapshot::from_json(s.queue.as_ref())
                    .without_committed_messages(&s.messages, &s.entries)
            })
            .unwrap_or_default();
        if let Some(ref sel_id) = self.selected_queue_id
            && !visible_queue.items.iter().any(|item| &item.id == sel_id)
        {
            self.selected_queue_id = None;
        }
        let inner_editor_w = width_usize.saturating_sub(4).max(8);
        let extra_image_paths: Vec<String> = ctx
            .draft
            .images
            .iter()
            .filter_map(|img| img.file_name().map(str::to_owned))
            .filter(|p| !p.is_empty() && !self.editor.text().contains(p.as_str()))
            .collect();
        let skill_badge = self
            .editor
            .skill_token()
            .and_then(|t| match t {
                InlineToken::Command { name, .. } => Some(name.clone()),
                InlineToken::FileRef { .. } => None,
            })
            .or_else(|| {
                self.editor
                    .has_compact_token()
                    .then(|| "/compact".to_owned())
            });
        // Compose `[skill]` badge + attachment image paths inline ahead of body text (`a5CiT`).
        let mut inline_prefix_spans: Vec<EditorInlinePrefixSpan> = Vec::new();
        if let Some(ref sk) = skill_badge {
            inline_prefix_spans.push(EditorInlinePrefixSpan {
                text: format!("[{sk}]"),
                kind: EditorPrefixKind::SkillBadge,
            });
            inline_prefix_spans.push(EditorInlinePrefixSpan {
                text: " ".to_owned(),
                kind: EditorPrefixKind::Space,
            });
        }
        for path in &extra_image_paths {
            inline_prefix_spans.push(EditorInlinePrefixSpan {
                text: path.clone(),
                kind: EditorPrefixKind::ImagePath,
            });
            inline_prefix_spans.push(EditorInlinePrefixSpan {
                text: " ".to_owned(),
                kind: EditorPrefixKind::Space,
            });
        }
        let inline_prefix_text: String = inline_prefix_spans
            .iter()
            .map(|s| s.text.as_str())
            .collect();
        let (wrapped_editor, (caret_col, caret_row)) = self
            .editor
            .layout_wrapped_with_prefix(inner_editor_w, &inline_prefix_spans);
        let editor_content_h = wrapped_editor.len().clamp(1, 6) as u16;
        // Allocate `content + 1` grid rows so GPUI centers the inner lines vertically with exact
        // `0.5 * cell_h` (`12px` at 16px font -> `48px` total for 1 line, matching `.pen` `V18mZa`).
        let editor_box_h = editor_content_h + 1;
        let status_h = 2u16;
        let footer_gap_h = u16::from(h >= 12);
        let tree_active = self.tree_panel.is_some();
        let queue_budget = h.saturating_sub(2 + editor_box_h + status_h + footer_gap_h);
        let queue_header_rows =
            u16::from(!tree_active && queue_budget >= 2 && !visible_queue.items.is_empty());
        let queue_item_rows = if tree_active {
            0
        } else {
            visible_queue
                .items
                .len()
                .min(4)
                .min(usize::from(queue_budget - queue_header_rows))
        };
        let queue_rows = queue_header_rows + queue_item_rows as u16;
        let dock_h = if tree_active {
            let avail_for_tree = h.saturating_sub(footer_gap_h + status_h + 2);
            let preferred_max = h.saturating_sub(footer_gap_h + status_h + 4);
            let max_tree = preferred_max.max(avail_for_tree.min(7)).min(avail_for_tree);
            let min_tree = 9u16.min(max_tree);
            (h / 2).clamp(min_tree, max_tree)
        } else {
            queue_rows + editor_box_h
        };
        if let Some(selected) = visible_queue
            .items
            .iter()
            .position(|item| Some(&item.id) == self.selected_queue_id.as_ref())
        {
            self.queue_view_start = self
                .queue_view_start
                .min(selected)
                .max((selected + 1).saturating_sub(queue_item_rows));
        } else {
            self.queue_view_start = 0;
        }
        self.queue_view_start = self
            .queue_view_start
            .min(visible_queue.items.len().saturating_sub(queue_item_rows));
        let queue_view_start = self.queue_view_start;

        let is_below_comp = !tree_active
            && matches!(
                self.popup,
                Some(TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. })
            );
        // Keep completion directly adjacent to composer border (GPUI adds a crisp 16px pixel gap)
        let comp_top_gap_h = 0u16;
        let comp_h = if is_below_comp {
            let item_count = match self.popup.as_ref() {
                Some(TuiPopup::SlashCompletion { items, .. }) => items.len(),
                Some(TuiPopup::FileCompletion { items, .. }) => items.len().max(1),
                _ => 0,
            };
            let desired = (item_count.clamp(1, 5) + 1) as u16;
            let avail = h.saturating_sub(2 + dock_h + comp_top_gap_h + footer_gap_h + status_h);
            if avail >= 2 { desired.min(avail) } else { 0 }
        } else {
            0
        };
        let comp_top_gap_h = if comp_h > 0 { comp_top_gap_h } else { 0 };

        // 3. Draw into MemoryBackend via Ratatui + collect GPUI overlay annotations
        let status_data = build_status_bar_data(
            ctx,
            &model_provider,
            &model_id,
            &thinking_level,
            spinner_frame,
        );
        let (footer_lines, status_capacity_meta) =
            render_status_bar_with_meta(width_usize, &status_data, palette);

        let mut new_hits: Vec<HitRegion> = Vec::new();
        let mut new_row_meta: Vec<RowRenderMeta> = vec![RowRenderMeta::default(); h as usize];
        let mut new_left_rails: Vec<(u16, u16, Rgb)> = Vec::new();
        let mut new_outer_boxes: Vec<OverlayBoxRect> = Vec::new();
        let mut cursor_pos = Position::new(0, 0);
        let mut cursor_visible = false;
        let mut cursor_thin_bar = false;
        let mut conv_rect_out = Rect::default();
        let mut editor_rect_out = Rect::default();
        let mut editor_inner_out = Rect::default();
        let mut comp_rect_out = Rect::default();
        let mut footer_rect_out = Rect::default();
        let mut popup_rect_out: Option<Rect> = None;
        let mut popup_input_out = None;
        let mut tree_rect_out: Option<Rect> = None;
        let mut editor_scroll_out = 0;

        let total_conv_lines = self.cached_conv_lines.len();
        let scroll_mode_snapshot = self.scroll_mode.clone();
        let cached_lines_ref = &self.cached_conv_lines;
        let editor_empty = self.editor.is_empty() && extra_image_paths.is_empty();
        let popup_ref = self.popup.as_ref();
        let mut tree_panel_opt = self.tree_panel.take();
        let popup_preedit = self
            .popup_input
            .is_composing()
            .then(|| self.popup_input.virtual_text());
        let popup_caret_col = self.popup_input.caret_display_width();
        let selection_ref = self.selection;
        let bitlocker_modal_active = self.is_bitlocker_modal_active();
        let focused = ctx.focused;
        let cursor_blink = ctx.cursor_blink_on;
        let selected_queue_ref = self.selected_queue_id.as_deref();
        let active_sid_ref = ctx.active_session_id;

        let mut computed_top = self.scroll_top_line;
        let mut anchor_top_line = self.scroll_top_line;
        let mut conv_view_rows = 1usize;

        let completed = self.terminal.draw(|frame| {
            let area = frame.area();
            frame.render_widget(
                Block::default().style(Style::default().bg(palette.bg_workspace.to_ratatui())),
                area,
            );

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(2),
                    Constraint::Length(dock_h),
                    Constraint::Length(comp_top_gap_h),
                    Constraint::Length(comp_h),
                    Constraint::Length(footer_gap_h),
                    Constraint::Length(status_h),
                ])
                .split(area);

            let conv_rect = chunks[0];
            let dock_rect = chunks[1];
            let comp_rect = chunks[3];
            let footer_rect = chunks[5];
            let queue_rect = Rect::new(dock_rect.x, dock_rect.y, dock_rect.width, queue_rows);
            let editor_rect = Rect::new(
                dock_rect.x,
                dock_rect.y + queue_rows,
                dock_rect.width,
                dock_rect.height.saturating_sub(queue_rows),
            );
            conv_rect_out = conv_rect;
            editor_rect_out = editor_rect;
            comp_rect_out = comp_rect;
            footer_rect_out = footer_rect;
            conv_view_rows = conv_rect.height.max(1) as usize;

            // Resolve scroll top: keep visual-unit anchor unclamped by logical line count so
            // tall multi-unit rows near the bottom do not jump upward on streaming rebuilds.
            let max_top = total_conv_lines.saturating_sub(conv_view_rows);
            let max_line_idx = total_conv_lines.saturating_sub(1);
            let resolved_anchor = match &scroll_mode_snapshot {
                TuiScrollMode::FollowBottom => max_top,
                TuiScrollMode::Pinned(anchor) => {
                    if !conv_rebuilt {
                        computed_top.min(max_line_idx)
                    } else {
                        let found = cached_lines_ref
                            .iter()
                            .enumerate()
                            .find(|(_, l)| {
                                l.block_id == anchor.block_id
                                    && l.logical_offset == anchor.line_offset
                            })
                            .map(|(index, _)| index)
                            .or_else(|| {
                                cached_lines_ref
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, l)| {
                                        l.block_id == anchor.block_id
                                            && l.logical_offset <= anchor.line_offset
                                    })
                                    .max_by_key(|(_, l)| l.logical_offset)
                                    .map(|(index, _)| index)
                            })
                            .or_else(|| {
                                cached_lines_ref
                                    .iter()
                                    .position(|l| l.block_id == anchor.block_id)
                            })
                            .unwrap_or(computed_top);
                        found.min(max_line_idx)
                    }
                }
            };
            anchor_top_line = resolved_anchor;
            let top = resolved_anchor.min(max_top);
            computed_top = top;

            // Paint visible conversation slice & emit per-row visual hints
            let visible_end = (top + conv_view_rows).min(total_conv_lines);
            let visible_lines: Vec<Line<'static>> = cached_lines_ref[top..visible_end]
                .iter()
                .enumerate()
                .map(|(rel_y, cl)| {
                    let screen_y = conv_rect.y + (rel_y as u16);
                    if let Some(meta) = new_row_meta.get_mut(screen_y as usize) {
                        meta.heading_level = cl.heading_level;
                        meta.table_header = cl.table_header;
                        meta.compact_text = cl.compact_text;
                        meta.compact_spacer = cl.compact_spacer;
                        meta.quote_rail_col = cl.quote_rail_col;
                        meta.guide_rail_col = cl.guide_rail_col;
                        meta.bottom_rule = cl.bottom_rule;
                        meta.card_border = cl.card_border;
                        meta.context_bar = cl.context_bar;
                        meta.branding_art = cl.branding_art;
                    }
                    for h in &cl.hits {
                        let rx = conv_rect.x.saturating_add(h.col_start);
                        let rw = h.col_end.saturating_sub(h.col_start).max(1);
                        new_hits.push(HitRegion::new(
                            Rect::new(rx, screen_y, rw, 1),
                            h.action.clone(),
                        ));
                    }
                    cl.line_for_spinner(spinner_frame, width_usize)
                })
                .collect();
            frame.render_widget(Paragraph::new(visible_lines), conv_rect);

            // Scroll-to-bottom clickable hint when pinned above bottom
            if matches!(scroll_mode_snapshot, TuiScrollMode::Pinned(_))
                && max_top > top
                && conv_rect.height >= 2
                && conv_rect.width >= 20
            {
                let below = max_top.saturating_sub(top);
                let pill_text = format!(" ↓ 回到底部 ({below} 行) ");
                let pill_w = pill_text.width() as u16;
                if pill_w + 2 <= conv_rect.width {
                    let pill_x = conv_rect.x + conv_rect.width.saturating_sub(pill_w + 1);
                    let pill_y = conv_rect.bottom().saturating_sub(1);
                    let pill_rect = Rect::new(pill_x, pill_y, pill_w, 1);
                    if let Some(meta) = new_row_meta.get_mut(pill_y as usize) {
                        meta.compact_spacer = false;
                    }
                    Clear.render(pill_rect, frame.buffer_mut());
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            pill_text,
                            Style::default()
                                .fg(palette.accent_ink.to_ratatui())
                                .bg(palette.bg_surface.to_ratatui())
                                .add_modifier(Modifier::BOLD),
                        ))),
                        pill_rect,
                    );
                    new_hits.push(HitRegion::new(pill_rect, HitAction::ScrollToBottom));
                }
            }

            if let Some(ref mut tree_panel) = tree_panel_opt {
                tree_rect_out = Some(dock_rect);
                editor_rect_out = Rect::default();
                editor_inner_out = Rect::default();
                let mut tree_rails: Vec<(Rect, Rgb)> = Vec::new();
                let tree_input = tree_panel.render(
                    frame,
                    dock_rect,
                    popup_preedit.as_deref(),
                    spinner_frame,
                    palette,
                    &mut new_hits,
                    &mut tree_rails,
                    &mut new_outer_boxes,
                    &mut new_row_meta,
                );
                for (rail_rect, rail_color) in tree_rails {
                    new_left_rails.push((rail_rect.x, rail_rect.y, rail_color));
                }
                if let Some((input_row, prefix_width)) = tree_input {
                    popup_input_out = Some((input_row, prefix_width));
                    cursor_pos = Position::new(
                        input_row.x
                            + (prefix_width + popup_caret_col)
                                .min(usize::from(input_row.width.saturating_sub(1)))
                                as u16,
                        input_row.y,
                    );
                    cursor_visible = focused && cursor_blink;
                    cursor_thin_bar = true;
                    if cursor_visible {
                        frame.set_cursor_position(cursor_pos);
                    }
                }
            } else {
                // Attached queue rows inside unified composite dock (`erXCw`: `OggxH`/`OZFxc`/`a3oCUs`)
                if queue_rect.height > 0 {
                    let mut q_lines = Vec::with_capacity(queue_rect.height as usize);
                    let inner_w = usize::from(queue_rect.width);
                    let mut row_cursor = queue_rect.y;
                    if queue_header_rows > 0 {
                        let q_count = visible_queue.items.len();
                        let left_hdr = format!("  排队 · {q_count}");
                        let has_steering = visible_queue.has_steering();
                        let selected_editable = selected_queue_ref.is_some_and(|sel| {
                            visible_queue
                                .items
                                .iter()
                                .any(|item| item.id == sel && !item.is_steering())
                        });
                        let (right_hdr, right_color) = if selected_editable {
                            (
                                "Alt+Q 覆盖编辑 · Alt+↑↓ 排序 · Ctrl+Enter 发送  ",
                                palette.accent_ink,
                            )
                        } else if has_steering {
                            ("打断中 · 待工具完成后切入  ", palette.accent_ink)
                        } else {
                            ("Ctrl+↑ 选中排队项  ", palette.text_muted)
                        };
                        let right_cut = truncate_to_width_ellipsis(
                            right_hdr,
                            inner_w.saturating_sub(left_hdr.width() + 2),
                        );
                        let pad = inner_w.saturating_sub(left_hdr.width() + right_cut.width());
                        q_lines.push(Line::from(vec![
                            Span::styled(
                                left_hdr,
                                Style::default()
                                    .fg(palette.text_secondary.to_ratatui())
                                    .bg(palette.bg_workspace.to_ratatui())
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                " ".repeat(pad),
                                Style::default().bg(palette.bg_workspace.to_ratatui()),
                            ),
                            Span::styled(
                                right_cut,
                                Style::default()
                                    .fg(right_color.to_ratatui())
                                    .bg(palette.bg_workspace.to_ratatui()),
                            ),
                        ]));
                        if let Some(meta) = new_row_meta.get_mut(row_cursor as usize) {
                            meta.bottom_rule = Some((
                                queue_rect.x,
                                queue_rect.x + queue_rect.width,
                                palette.border_subtle,
                            ));
                        }
                        row_cursor += 1;
                    }

                    let mut seq_num = visible_queue.items[..queue_view_start]
                        .iter()
                        .filter(|item| item.status == "pending" && item.delivery == "queue")
                        .count();
                    for item in visible_queue
                        .items
                        .iter()
                        .skip(queue_view_start)
                        .take(queue_item_rows)
                    {
                        let qy = row_cursor;
                        row_cursor += 1;
                        let is_sel = selected_queue_ref == Some(item.id.as_str());
                        let is_failed = item.status == "failed";
                        let is_steer = item.is_steering();
                        let row_bg = if is_sel {
                            palette.bg_hover
                        } else {
                            palette.bg_workspace
                        };
                        if is_sel {
                            new_left_rails.push((queue_rect.x, qy, palette.accent_ink));
                        }
                        if let Some(meta) = new_row_meta.get_mut(qy as usize) {
                            meta.bottom_rule = Some((
                                queue_rect.x,
                                queue_rect.x + queue_rect.width,
                                palette.border_subtle,
                            ));
                        }

                        let preview_raw = item.text.replace(['\r', '\n'], " ");
                        let mut spans =
                            vec![Span::styled("  ", Style::default().bg(row_bg.to_ratatui()))];
                        let mut used_w = 2usize;

                        if is_steer || is_failed {
                            let tag = if is_failed {
                                "[投递失败]"
                            } else {
                                "[steering]"
                            };
                            let tag_fg = if is_failed {
                                palette.status_danger
                            } else {
                                palette.steering_tag_fg
                            };
                            used_w += tag.width() + 2;
                            spans.push(Span::styled(
                                tag,
                                Style::default()
                                    .fg(tag_fg.to_ratatui())
                                    .bg(row_bg.to_ratatui()),
                            ));
                            spans
                                .push(Span::styled("  ", Style::default().bg(row_bg.to_ratatui())));
                        } else {
                            seq_num += 1;
                            let seq_str = format!("{seq_num}. ");
                            let seq_fg = if is_sel {
                                palette.text_primary
                            } else {
                                palette.text_muted
                            };
                            let tag = "[排队中]";
                            let tag_fg = if is_sel {
                                palette.user_msg_fg
                            } else {
                                palette.text_secondary
                            };
                            used_w += seq_str.width() + tag.width() + 2;
                            spans.push(Span::styled(
                                seq_str,
                                Style::default()
                                    .fg(seq_fg.to_ratatui())
                                    .bg(row_bg.to_ratatui()),
                            ));
                            spans.push(Span::styled(
                                tag,
                                Style::default()
                                    .fg(tag_fg.to_ratatui())
                                    .bg(row_bg.to_ratatui()),
                            ));
                            spans
                                .push(Span::styled("  ", Style::default().bg(row_bg.to_ratatui())));
                        }

                        let body_fg = if is_sel || is_steer {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        };
                        let body_budget = inner_w.saturating_sub(used_w + 2).max(4);
                        let body_cut = truncate_to_width_ellipsis(&preview_raw, body_budget);
                        used_w += body_cut.width();
                        let pad = inner_w.saturating_sub(used_w);
                        spans.push(Span::styled(
                            body_cut,
                            Style::default()
                                .fg(body_fg.to_ratatui())
                                .bg(row_bg.to_ratatui()),
                        ));
                        spans.push(Span::styled(
                            " ".repeat(pad),
                            Style::default().bg(row_bg.to_ratatui()),
                        ));
                        q_lines.push(Line::from(spans));
                        if active_sid_ref.is_some() && qy < area.bottom() {
                            new_hits.push(HitRegion::new(
                                Rect::new(queue_rect.x, qy, queue_rect.width, 1),
                                HitAction::SelectQueueItem(item.id.clone()),
                            ));
                        }
                    }
                    frame.render_widget(Paragraph::new(q_lines), queue_rect);
                }

                // Main composer surface (mutually elevated 1 tone when composer selected)
                let composer_selected =
                    selected_queue_ref.is_none() && focused && !bitlocker_modal_active;
                let editor_bg = if composer_selected {
                    palette.bg_surface
                } else {
                    palette.bg_workspace
                };
                frame.render_widget(
                    Block::default().style(Style::default().bg(editor_bg.to_ratatui())),
                    editor_rect,
                );

                let inner_ed = Rect::new(
                    editor_rect.x.saturating_add(2),
                    editor_rect.y,
                    editor_rect.width.saturating_sub(4),
                    editor_content_h.min(editor_rect.height),
                );
                let ed_scroll =
                    caret_row.saturating_sub(inner_ed.height.saturating_sub(1) as usize);
                editor_inner_out = inner_ed;
                editor_scroll_out = ed_scroll;
                let mut ed_lines = Vec::new();
                if editor_empty {
                    let placeholder = if has_messages {
                        "继续提问，或输入 / 调用命令、@ 引用文件…"
                    } else {
                        "输入问题，或输入 / 调用命令、@ 引用文件…"
                    };
                    ed_lines.push(Line::from(Span::styled(
                        truncate_to_width_ellipsis(placeholder, inner_ed.width as usize),
                        Style::default()
                            .fg(palette.text_muted.to_ratatui())
                            .bg(editor_bg.to_ratatui()),
                    )));
                } else {
                    let editor_line_bg = if self.editor.is_all_selected() {
                        palette.bg_selection
                    } else {
                        editor_bg
                    };
                    for (line_idx, wl) in wrapped_editor
                        .iter()
                        .skip(ed_scroll)
                        .take(inner_ed.height as usize)
                        .enumerate()
                    {
                        ed_lines.push(style_wrapped_editor_line(
                            wl,
                            ed_scroll + line_idx == 0,
                            palette,
                            editor_bg,
                            editor_line_bg,
                        ));
                    }
                }
                frame.render_widget(Paragraph::new(ed_lines), inner_ed);

                // Unified 1px physical outer border around queue + composer dock (`0px` corners)
                let dock_border = if focused && !bitlocker_modal_active {
                    palette.border_strong
                } else {
                    palette.border_subtle
                };
                new_outer_boxes.push(OverlayBoxRect {
                    x: dock_rect.x,
                    y: dock_rect.y,
                    w: dock_rect.width,
                    h: dock_rect.height,
                    border_color: dock_border,
                    divider_y: None,
                    divider_color: None,
                });

                if !bitlocker_modal_active
                    && selected_queue_ref.is_none()
                    && inner_ed.width > 0
                    && inner_ed.height > 0
                {
                    let cx = inner_ed.x + (caret_col as u16).min(inner_ed.width.saturating_sub(1));
                    let cy = inner_ed.y
                        + (caret_row.saturating_sub(ed_scroll) as u16)
                            .min(inner_ed.height.saturating_sub(1));
                    cursor_pos = Position::new(cx, cy);
                    cursor_visible =
                        focused && cursor_blink && (popup_ref.is_none() || is_below_comp);
                    cursor_thin_bar = editor_empty;
                    if cursor_visible {
                        frame.set_cursor_position(cursor_pos);
                    }
                }
            }

            // Below-composer `/` and `@` completion slot (`Zqfif`, between composer & status bar)
            if comp_rect.height >= 2
                && let Some(popup) = popup_ref
                && is_below_comp
            {
                popup_rect_out = Some(comp_rect);
                render_below_composer_completion(
                    frame,
                    comp_rect,
                    popup,
                    ctx.cwd,
                    palette,
                    &mut new_hits,
                    &mut new_left_rails,
                    &mut new_row_meta,
                );
            }

            // Footer 2-line Nerd Font status bar (`T-27`, `T-33`)
            if tree_active
                && footer_rect.y > 0
                && let Some(meta) = new_row_meta.get_mut((footer_rect.y - 1) as usize)
            {
                meta.bottom_rule =
                    Some((footer_rect.x, footer_rect.right(), palette.border_subtle));
                meta.bottom_rule_inset_px = if footer_gap_h > 0 { 10 } else { 0 };
            }
            if let Some(mut cap) = status_capacity_meta
                && let Some(meta) = new_row_meta.get_mut(footer_rect.y as usize)
            {
                cap.icon_col = cap.icon_col.saturating_add(footer_rect.x);
                cap.rail_start_col = cap.rail_start_col.saturating_add(footer_rect.x);
                cap.rail_end_col = cap.rail_end_col.saturating_add(footer_rect.x);
                cap.metrics_start_col = cap.metrics_start_col.saturating_add(footer_rect.x);
                cap.metrics_end_col = cap.metrics_end_col.saturating_add(footer_rect.x);
                meta.status_capacity = Some(cap);
            }
            frame.render_widget(Paragraph::new(footer_lines.to_vec()), footer_rect);

            // Modal popups (`/resume`, `/model`, `/thinking`, `/logout`, `/name`) anchored over conv
            if let Some(popup) = popup_ref
                && !is_below_comp
            {
                new_hits.clear();
                let overlay = render_popup_overlay(
                    frame,
                    conv_rect,
                    popup,
                    popup_preedit.as_deref(),
                    (&model_provider, &model_id),
                    &thinking_level,
                    palette,
                    &mut new_hits,
                );
                if let Some((outer_rect, geometry)) = overlay {
                    popup_rect_out = Some(outer_rect);
                    popup_input_out = geometry;
                    if let Some((input_row, prefix_width)) = geometry {
                        cursor_pos = Position::new(
                            input_row.x
                                + (prefix_width + popup_caret_col)
                                    .min(usize::from(input_row.width.saturating_sub(1)))
                                    as u16,
                            input_row.y,
                        );
                        cursor_visible = focused && cursor_blink;
                        cursor_thin_bar = false;
                    }
                }
            }

            if let Some(action) = &self.focused_action
                && let Some(region) = new_hits.iter().find(|region| &region.action == action)
            {
                let cell_bg = palette.bg_selection.to_ratatui();
                for x in region.rect.left()..region.rect.right().min(frame.area().right()) {
                    frame.buffer_mut()[(x, region.rect.y)].set_bg(cell_bg);
                }
            }

            // Highlight drag selection directly in buffer
            if let Some(sel) = selection_ref
                && !sel.is_empty()
            {
                let buf = frame.buffer_mut();
                let sel_bg = palette.bg_selection.to_ratatui();
                for y in 0..buf.area.height {
                    for x in 0..buf.area.width {
                        if sel.contains(x, y) {
                            buf[(x, y)].set_bg(sel_bg);
                        }
                    }
                }
            }
        });

        let Ok(frame) = completed;
        self.tree_panel = tree_panel_opt;
        self.logical_frame.clone_from(frame.buffer);
        extend_wide_cell_backgrounds(&mut self.logical_frame, palette.bg_selection.to_ratatui());
        // Build continuous visual-unit conversation rows covering the entire `conv_rect`
        // from top to bottom (with compact half-height spacers and zero overlay badges baked in).
        let total_units = self.conv_total_units();
        let viewport_units = conv_view_rows * 2;
        let max_top_units = total_units.saturating_sub(viewport_units);
        let max_top_units_f = max_top_units as f64;
        let vis_top_units_f =
            if matches!(self.scroll_mode, TuiScrollMode::FollowBottom) || max_top_units == 0 {
                self.scroll_sub_row = 0.0;
                max_top_units_f
            } else if !conv_rebuilt && self.scroll_visual_explicit {
                self.scroll_visual_units.clamp(0.0, max_top_units_f)
            } else {
                let line_start = self
                    .conv_line_offsets
                    .get(anchor_top_line)
                    .copied()
                    .unwrap_or(0) as f64;
                let line_u = self
                    .cached_conv_lines
                    .get(anchor_top_line)
                    .map_or(2.0, |l| f64::from(l.height_units.max(1)));
                let clamped = (line_start + f64::from(self.scroll_sub_row) * line_u)
                    .clamp(0.0, max_top_units_f);
                if self.scroll_visual_explicit {
                    let top_u = clamped.floor() as usize;
                    let resolved_line = self.line_index_at_unit(top_u);
                    let resolved_start = self
                        .conv_line_offsets
                        .get(resolved_line)
                        .copied()
                        .unwrap_or(0) as f64;
                    let resolved_u = self
                        .cached_conv_lines
                        .get(resolved_line)
                        .map_or(2.0, |l| f64::from(l.height_units.max(1)));
                    self.scroll_sub_row =
                        ((clamped - resolved_start) / resolved_u).clamp(0.0, 0.9999) as f32;
                }
                clamped
            };
        self.scroll_visual_units = vis_top_units_f;
        let resolved_top_line = if !self.scroll_visual_explicit
            || matches!(self.scroll_mode, TuiScrollMode::FollowBottom)
            || max_top_units == 0
        {
            computed_top
        } else {
            self.line_index_at_unit(vis_top_units_f.floor() as usize)
        };

        if matches!(self.scroll_mode, TuiScrollMode::Pinned(_))
            && vis_top_units_f + 0.05 < max_top_units_f
            && conv_rect_out.height >= 2
            && conv_rect_out.width >= 20
        {
            let vis_bottom_limit = vis_top_units_f + viewport_units as f64 - 0.05;
            let first_below = self
                .conv_line_offsets
                .partition_point(|&off| (off as f64) < vis_bottom_limit)
                .min(total_conv_lines);
            let below_lines = total_conv_lines.saturating_sub(first_below).max(1);
            self.scroll_to_bottom_badge = Some(ScrollToBottomBadge { below_lines });
        } else {
            self.scroll_to_bottom_badge = None;
        }

        self.conv_visible_rows.clear();
        if !self.cached_conv_lines.is_empty() && conv_rect_out.width > 0 {
            self.conv_row_raster_cache
                .sync_env(conv_rect_out.width, palette.bg_workspace);
            let start_unit = vis_top_units_f.floor() as usize;
            let vis_start = self.line_index_at_unit(start_unit);
            let end_unit_limit = vis_top_units_f + viewport_units as f64 + 0.05;
            let row_area = Rect::new(0, 0, conv_rect_out.width, 1);
            let sel_bg = palette.bg_selection.to_ratatui();
            let ws_bg = palette.bg_workspace.to_ratatui();
            let active_sel = self.conv_selection.filter(|s| !s.is_empty());
            let mut idx = vis_start;
            while idx < total_conv_lines {
                let line_start_u = self.conv_line_offsets.get(idx).copied().unwrap_or(0) as f64;
                if line_start_u >= end_unit_limit {
                    break;
                }
                let cl = &self.cached_conv_lines[idx];
                let row_has_focus = self
                    .focused_action
                    .as_ref()
                    .is_some_and(|focused_act| cl.hits.iter().any(|h| &h.action == focused_act));
                let row_has_sel = active_sel.is_some_and(|csel| {
                    let (lo, hi) = if csel.anchor_line <= csel.focus_line {
                        (csel.anchor_line, csel.focus_line)
                    } else {
                        (csel.focus_line, csel.anchor_line)
                    };
                    idx >= lo && idx <= hi
                });
                let cacheable = !cl.is_dynamic() && !row_has_focus && !row_has_sel;
                let rbuf_arc =
                    if cacheable && let Some(cached) = self.conv_row_raster_cache.get(idx) {
                        cached
                    } else {
                        let mut rbuf = Buffer::empty(row_area);
                        Block::default()
                            .style(Style::default().bg(ws_bg))
                            .render(row_area, &mut rbuf);
                        Paragraph::new(vec![cl.line_for_spinner(spinner_frame, width_usize)])
                            .render(row_area, &mut rbuf);
                        if row_has_focus && let Some(ref focused_act) = self.focused_action {
                            for h in &cl.hits {
                                if &h.action == focused_act {
                                    let x0 = h.col_start.min(row_area.width);
                                    let x1 = h.col_end.min(row_area.width);
                                    for x in x0..x1 {
                                        rbuf[(x, 0)].set_bg(sel_bg);
                                    }
                                }
                            }
                        }
                        if row_has_sel && let Some(csel) = active_sel {
                            for x in 0..row_area.width {
                                if csel.contains(conv_rect_out.x.saturating_add(x), idx) {
                                    rbuf[(x, 0)].set_bg(sel_bg);
                                }
                            }
                        }
                        extend_wide_cell_backgrounds(&mut rbuf, sel_bg);
                        let arc = Arc::new(rbuf);
                        if cacheable {
                            self.conv_row_raster_cache.insert(idx, Arc::clone(&arc));
                        }
                        arc
                    };
                self.conv_visible_rows.push(ConvVisibleRow {
                    line_idx: idx,
                    y_units_rel: (line_start_u - vis_top_units_f) as f32,
                    height_units: cl.height_units.max(1),
                    meta: RowRenderMeta {
                        heading_level: cl.heading_level,
                        table_header: cl.table_header,
                        compact_text: cl.compact_text,
                        compact_spacer: cl.compact_spacer,
                        quote_rail_col: cl.quote_rail_col,
                        guide_rail_col: cl.guide_rail_col,
                        bottom_rule: cl.bottom_rule,
                        card_border: cl.card_border,
                        context_bar: cl.context_bar,
                        branding_art: cl.branding_art,
                        ..RowRenderMeta::default()
                    },
                    buffer: rbuf_arc,
                });
                idx += 1;
            }
        }
        // Render 1 extra spillover row below `conv_rect` when sub-row pixel scrolling is active
        let overflow_idx = computed_top + conv_view_rows;
        if self.scroll_sub_row > 0.0
            && conv_rect_out.width > 0
            && let Some(cl) = self.cached_conv_lines.get(overflow_idx)
        {
            self.conv_row_raster_cache
                .sync_env(conv_rect_out.width, palette.bg_workspace);
            let obuf_arc = if !cl.is_dynamic()
                && let Some(cached) = self.conv_row_raster_cache.get(overflow_idx)
            {
                cached
            } else {
                let row_area = Rect::new(0, 0, conv_rect_out.width, 1);
                let mut obuf = Buffer::empty(row_area);
                Block::default()
                    .style(Style::default().bg(palette.bg_workspace.to_ratatui()))
                    .render(row_area, &mut obuf);
                Paragraph::new(vec![cl.line.clone()]).render(row_area, &mut obuf);
                extend_wide_cell_backgrounds(&mut obuf, palette.bg_selection.to_ratatui());
                let arc = Arc::new(obuf);
                if !cl.is_dynamic() {
                    self.conv_row_raster_cache
                        .insert(overflow_idx, Arc::clone(&arc));
                }
                arc
            };
            self.conv_overflow_buf = obuf_arc;
            self.conv_overflow_meta = RowRenderMeta {
                heading_level: cl.heading_level,
                table_header: cl.table_header,
                compact_text: cl.compact_text,
                compact_spacer: cl.compact_spacer,
                quote_rail_col: cl.quote_rail_col,
                guide_rail_col: cl.guide_rail_col,
                bottom_rule: cl.bottom_rule,
                card_border: cl.card_border,
                context_bar: cl.context_bar,
                branding_art: cl.branding_art,
                ..RowRenderMeta::default()
            };
            self.conv_overflow_present = true;
        } else {
            self.conv_overflow_present = false;
        }
        self.scroll_top_line = resolved_top_line;
        self.last_conv_viewport_rows = conv_view_rows;
        self.last_conv_rect = conv_rect_out;
        self.last_editor_rect = editor_rect_out;
        self.last_editor_inner = editor_inner_out;
        self.last_completion_rect = comp_rect_out;
        self.last_footer_rect = footer_rect_out;
        self.last_popup_rect = popup_rect_out;
        self.last_popup_input = popup_input_out;
        self.last_tree_rect = tree_rect_out;
        self.last_editor_scroll = editor_scroll_out;
        self.last_editor_wrap_width = inner_editor_w;
        self.last_editor_inline_prefix = inline_prefix_text;
        self.hit_regions = new_hits;
        self.row_meta = new_row_meta;
        self.left_rails = new_left_rails;
        self.outer_boxes = new_outer_boxes;
        self.cursor_hint = CursorVisualHint {
            thin_bar: cursor_thin_bar,
        };
        self.cursor_pos = cursor_pos;
        self.cursor_visible = cursor_visible;
    }
}

/// Fallback plain-text extraction for conversation lines without an explicit `CopySlice`
/// (e.g. Markdown tables, tool headers/details, runbook headers, BitLocker prompts, branding).
fn extract_conv_line_fallback(
    line: &Line<'_>,
    conv_x: usize,
    contains: impl Fn(u16) -> bool,
) -> Option<String> {
    let mut x = conv_x;
    let mut text = String::new();
    let mut selected_any = false;
    for span in &line.spans {
        for glyph in span.content.graphemes(true) {
            let w = glyph.width();
            if w == 0 {
                if selected_any && x > conv_x && contains((x - 1) as u16) {
                    text.push_str(glyph);
                }
                continue;
            }
            let next = x + w;
            if (x..next).any(|col| contains(col as u16)) {
                text.push_str(glyph);
                selected_any = true;
            }
            x = next;
        }
    }
    if text.is_empty() {
        return None;
    }
    let cleaned = strip_tui_chrome_prefixes(&text);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Renders one wrapped composer line, styling inline `[skill]` badges and attachment image paths
/// ahead of editable body text (`IoYJe > ojg3K > a5CiT`) without shifting column coordinates.
fn style_wrapped_editor_line(
    wl: &WrappedEditorLine,
    is_first_line: bool,
    palette: TuiPalette,
    editor_bg: Rgb,
    body_bg: Rgb,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for &(start, end, kind) in &wl.prefix_ranges {
        if start >= end || end > wl.text.len() {
            continue;
        }
        let st = match kind {
            EditorPrefixKind::SkillBadge => Style::default()
                .fg(palette.accent_ink.to_ratatui())
                .bg(editor_bg.to_ratatui()),
            EditorPrefixKind::ImagePath => Style::default()
                .fg(palette.text_secondary.to_ratatui())
                .bg(editor_bg.to_ratatui()),
            EditorPrefixKind::Space => Style::default().bg(editor_bg.to_ratatui()),
        };
        spans.push(Span::styled(wl.text[start..end].to_owned(), st));
    }

    let body_start = wl.body_byte_start.min(wl.text.len());
    let body_text = &wl.text[body_start..];
    let prefix_cols = wl.text[..body_start].width();
    if let Some((ps, pe)) = wl.preedit_cols {
        let body_ps = ps.saturating_sub(prefix_cols);
        let body_pe = pe.saturating_sub(prefix_cols);
        spans.extend(style_preedit_spans(
            body_text, body_ps, body_pe, palette, editor_bg,
        ));
    } else if !body_text.is_empty() {
        let body_is_leading_cmd = is_first_line && body_start == 0;
        spans.extend(style_composer_spans(
            body_text,
            body_is_leading_cmd,
            palette,
            body_bg,
        ));
    }

    if spans.is_empty() {
        spans.push(Span::styled(
            String::new(),
            Style::default()
                .fg(palette.text_primary.to_ratatui())
                .bg(body_bg.to_ratatui()),
        ));
    }
    Line::from(spans)
}

/// Highlights leading `/command` and `@file` tokens in `$accent-ink` without shifting column widths.
fn style_composer_spans(
    text: &str,
    is_first_line: bool,
    palette: TuiPalette,
    bg: Rgb,
) -> Vec<Span<'static>> {
    let normal = Style::default()
        .fg(palette.text_primary.to_ratatui())
        .bg(bg.to_ratatui());
    let accent = Style::default()
        .fg(palette.accent_ink.to_ratatui())
        .bg(bg.to_ratatui());
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;

    if is_first_line && text.starts_with('/') {
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        spans.push(Span::styled(text[..i].to_owned(), accent));
    }

    let mut plain_start = i;
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        let prev_is_boundary = i == 0
            || text[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if ch == '@' && prev_is_boundary {
            if i > plain_start {
                spans.push(Span::styled(text[plain_start..i].to_owned(), normal));
            }
            let tok_start = i;
            i += 1;
            while i < bytes.len() {
                let c = text[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(text[tok_start..i].to_owned(), accent));
            plain_start = i;
            continue;
        }
        i += ch.len_utf8();
    }
    if plain_start < text.len() {
        spans.push(Span::styled(text[plain_start..].to_owned(), normal));
    }
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), normal));
    }
    spans
}

/// Renders `/` and `@` completion inside the auto-expanded blank area between the
/// main composer and the 2-line footer status bar (`IoYJe` `Zqfif`, max 5 rows).
#[allow(clippy::too_many_arguments)]
fn render_below_composer_completion(
    frame: &mut ratatui::Frame<'_>,
    rect: Rect,
    popup: &TuiPopup,
    cwd: &str,
    palette: TuiPalette,
    hits: &mut Vec<HitRegion>,
    left_rails: &mut Vec<(u16, u16, Rgb)>,
    row_meta: &mut [RowRenderMeta],
) {
    const ICON_FILE: &str = "\u{EA7B}";
    const ICON_FOLDER: &str = "\u{EA83}";

    frame.render_widget(
        Block::default().style(Style::default().bg(palette.bg_workspace.to_ratatui())),
        rect,
    );
    let inner_w = usize::from(rect.width);
    let list_rows = usize::from(rect.height.saturating_sub(1)).min(5);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(usize::from(rect.height));

    let (counter, hint) = match popup {
        TuiPopup::SlashCompletion {
            items, selected, ..
        } => {
            let start = selected.saturating_sub(list_rows.saturating_sub(1));
            for (rel, (idx, spec)) in items
                .iter()
                .enumerate()
                .skip(start)
                .take(list_rows)
                .enumerate()
            {
                let y = rect.y + rel as u16;
                let is_sel = idx == *selected;
                let bg = if is_sel {
                    palette.bg_hover
                } else {
                    palette.bg_workspace
                };
                if is_sel {
                    left_rails.push((rect.x, y, palette.accent_ink));
                }
                let cmd_style = if is_sel {
                    Style::default()
                        .fg(palette.accent_ink.to_ratatui())
                        .bg(bg.to_ratatui())
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(palette.text_primary.to_ratatui())
                        .bg(bg.to_ratatui())
                };
                let desc_fg = if is_sel {
                    palette.text_primary
                } else {
                    palette.text_secondary
                };
                // Follow command name with a compact 2-col gap (~16–19px, `IoYJe > c09V6 > LHRQT`, `T-28`).
                let cmd_col = format!("  {}  ", spec.command);
                let desc_budget = inner_w.saturating_sub(cmd_col.width());
                let desc = truncate_to_width_ellipsis(spec.description, desc_budget);
                let pad = inner_w.saturating_sub(cmd_col.width() + desc.width());
                lines.push(Line::from(vec![
                    Span::styled(cmd_col, cmd_style),
                    Span::styled(
                        desc,
                        Style::default()
                            .fg(desc_fg.to_ratatui())
                            .bg(bg.to_ratatui()),
                    ),
                    Span::styled(" ".repeat(pad), Style::default().bg(bg.to_ratatui())),
                ]));
                hits.push(HitRegion::new(
                    Rect::new(rect.x, y, rect.width, 1),
                    HitAction::SelectPopupItem(idx),
                ));
            }
            (
                format!(
                    "  ({}/{})",
                    if items.is_empty() { 0 } else { selected + 1 },
                    items.len()
                ),
                "↑↓ 选择 · Tab / Enter 确认 · Esc 关闭  ",
            )
        }
        TuiPopup::FileCompletion {
            items, selected, ..
        } => {
            if items.is_empty() {
                lines.push(Line::from(Span::styled(
                    truncate_to_width_ellipsis("  正在检索工作目录文件…", inner_w),
                    Style::default().fg(palette.text_muted.to_ratatui()),
                )));
            } else {
                let start = selected.saturating_sub(list_rows.saturating_sub(1));
                for (rel, (idx, path)) in items
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(list_rows)
                    .enumerate()
                {
                    let y = rect.y + rel as u16;
                    let is_sel = idx == *selected;
                    let bg = if is_sel {
                        palette.bg_hover
                    } else {
                        palette.bg_workspace
                    };
                    if is_sel {
                        left_rails.push((rect.x, y, palette.accent_ink));
                    }
                    let is_dir = path.ends_with('/') || path.ends_with('\\');
                    let icon = if is_dir { ICON_FOLDER } else { ICON_FILE };
                    let icon_fg = if is_sel {
                        palette.accent_ink
                    } else {
                        palette.text_muted
                    };
                    let path_style = if is_sel {
                        Style::default()
                            .fg(palette.text_primary.to_ratatui())
                            .bg(bg.to_ratatui())
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(palette.text_secondary.to_ratatui())
                            .bg(bg.to_ratatui())
                    };
                    let right_lbl = if is_dir {
                        "目录  ".to_owned()
                    } else if let Ok(meta) = std::fs::metadata(std::path::Path::new(cwd).join(path))
                    {
                        format!("{}  ", format_compact_file_size(meta.len()))
                    } else {
                        String::new()
                    };
                    let lead = format!("  {icon} ");
                    let path_budget = inner_w.saturating_sub(lead.width() + right_lbl.width() + 1);
                    let path_cut = truncate_to_width_ellipsis(path, path_budget);
                    let pad =
                        inner_w.saturating_sub(lead.width() + path_cut.width() + right_lbl.width());
                    if !right_lbl.is_empty()
                        && let Some(meta) = row_meta.get_mut(y as usize)
                    {
                        meta.compact_text_from_col =
                            Some(rect.x + (lead.width() + path_cut.width() + pad) as u16);
                    }
                    lines.push(Line::from(vec![
                        Span::styled(
                            lead,
                            Style::default()
                                .fg(icon_fg.to_ratatui())
                                .bg(bg.to_ratatui()),
                        ),
                        Span::styled(path_cut, path_style),
                        Span::styled(" ".repeat(pad), Style::default().bg(bg.to_ratatui())),
                        Span::styled(
                            right_lbl,
                            Style::default()
                                .fg(palette.text_muted.to_ratatui())
                                .bg(bg.to_ratatui()),
                        ),
                    ]));
                    hits.push(HitRegion::new(
                        Rect::new(rect.x, y, rect.width, 1),
                        HitAction::SelectPopupItem(idx),
                    ));
                }
            }
            (
                format!(
                    "  ({}/{})",
                    if items.is_empty() { 0 } else { selected + 1 },
                    items.len()
                ),
                "↑↓ 选择 · Tab / Enter 确认 · Esc 关闭  ",
            )
        }
        _ => (String::new(), ""),
    };

    while lines.len() < list_rows {
        lines.push(Line::default());
    }
    let hint_cut = truncate_to_width_ellipsis(hint, inner_w.saturating_sub(counter.width() + 1));
    let pad = inner_w.saturating_sub(counter.width() + hint_cut.width());
    let footer_y = rect.y + lines.len() as u16;
    if let Some(meta) = row_meta.get_mut(footer_y as usize) {
        meta.compact_text = true;
        meta.bottom_rule = Some((rect.x, rect.x + rect.width, palette.border_subtle));
    }
    lines.push(Line::from(vec![
        Span::styled(
            counter,
            Style::default().fg(palette.text_muted.to_ratatui()),
        ),
        Span::raw(" ".repeat(pad)),
        Span::styled(
            hint_cut,
            Style::default().fg(palette.text_muted.to_ratatui()),
        ),
    ]));
    frame.render_widget(Paragraph::new(lines), rect);
}

/// Cells reserved for a wide grapheme share its background and selection.
fn extend_wide_cell_backgrounds(buffer: &mut Buffer, selected: ratatui::style::Color) {
    for y in 0..buffer.area.height {
        let mut x = 0u16;
        while x < buffer.area.width {
            let cell = &buffer[(x, y)];
            let end = x
                .saturating_add(cell.symbol().width().max(1) as u16)
                .min(buffer.area.width);
            if end - x > 1 {
                let bg = if (x..end).any(|col| buffer[(col, y)].bg == selected) {
                    selected
                } else {
                    cell.bg
                };
                for col in x..end {
                    buffer[(col, y)].set_bg(bg);
                }
            }
            x = end;
        }
    }
}

fn popup_confirmation_text(popup: &TuiPopup) -> Option<String> {
    match popup {
        TuiPopup::ConfirmOutboxDestructive { message, .. } => Some(message.clone()),
        TuiPopup::LogoutProvider {
            confirming: Some(provider),
            ..
        } => Some(format!(
            "确认退出 {} ({})？Enter 确认，Esc 取消。",
            provider.name, provider.id
        )),
        _ => None,
    }
}

fn confirmation_rows(text: &str, rect: Rect) -> Vec<Line<'static>> {
    wrap_plain_text(
        text,
        usize::from(rect.width.saturating_sub(2)),
        Style::default(),
    )
}

fn popup_fits(rect: Rect) -> bool {
    rect.height >= 4 && rect.width >= 16
}

#[allow(clippy::too_many_arguments)]
fn render_popup_overlay(
    frame: &mut ratatui::Frame<'_>,
    conv_rect: Rect,
    popup: &TuiPopup,
    popup_preedit: Option<&str>,
    active_model: (&str, &str),
    active_thinking: &str,
    palette: TuiPalette,
    hits: &mut Vec<HitRegion>,
) -> Option<(Rect, Option<(Rect, usize)>)> {
    if !popup_fits(conv_rect) {
        return None;
    }
    let max_h = conv_rect.height.min(12);
    let confirmation =
        popup_confirmation_text(popup).map(|text| confirmation_rows(&text, conv_rect));
    let popup_h = if let Some(ref rows) = confirmation {
        (rows.len() + 2).clamp(4, usize::from(max_h)) as u16
    } else {
        match popup {
            TuiPopup::RenameSession { .. } | TuiPopup::ConfirmOutboxDestructive { .. } => {
                5.min(max_h)
            }
            TuiPopup::SlashCompletion { items, .. } => (items.len() as u16 + 2).clamp(4, max_h),
            TuiPopup::FileCompletion { items, .. } => (items.len() as u16 + 2).clamp(4, max_h),
            TuiPopup::ResumeSession { items, .. } => {
                items.len().saturating_add(3).clamp(4, usize::from(max_h)) as u16
            }
            TuiPopup::SelectModel { items, .. } => {
                items.len().saturating_add(3).clamp(4, usize::from(max_h)) as u16
            }
            TuiPopup::SelectThinking { levels, .. } => (levels.len() as u16 + 2).clamp(4, max_h),
            TuiPopup::LogoutProvider { items, .. } => (items.len() as u16 + 2).clamp(4, max_h),
        }
    };
    let popup_rect = Rect::new(
        conv_rect.x,
        conv_rect.y + conv_rect.height.saturating_sub(popup_h),
        conv_rect.width,
        popup_h,
    );

    Clear.render(popup_rect, frame.buffer_mut());
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Line::from(Span::styled(
            format!(" {} ", popup.title()),
            Style::default()
                .fg(palette.text_primary.to_ratatui())
                .add_modifier(Modifier::BOLD),
        )))
        .border_style(Style::default().fg(palette.border_strong.to_ratatui()))
        .style(Style::default().bg(palette.bg_surface.to_ratatui()));
    let inner = block.inner(popup_rect);
    block.render(popup_rect, frame.buffer_mut());

    let inner_w = inner.width as usize;
    let max_rows = inner.height as usize;
    if let Some(rows) = confirmation {
        let style = Style::default().fg(palette.status_warning.to_ratatui());
        let lines = if rows.len() > max_rows {
            vec![Line::styled("放大终端区域后确认。", style)]
        } else {
            rows.into_iter().map(|line| line.style(style)).collect()
        };
        frame.render_widget(Paragraph::new(lines), inner);
        return Some((popup_rect, None));
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut input_prefix = None;
    let sel_st = Style::default()
        .fg(palette.text_on_accent.to_ratatui())
        .bg(palette.accent_solid.to_ratatui())
        .add_modifier(Modifier::BOLD);
    let normal_st = Style::default()
        .fg(palette.text_primary.to_ratatui())
        .bg(palette.bg_surface.to_ratatui());
    let muted_st = Style::default()
        .fg(palette.text_muted.to_ratatui())
        .bg(palette.bg_surface.to_ratatui());

    match popup {
        TuiPopup::SlashCompletion {
            items, selected, ..
        } => {
            let start = selected.saturating_sub(max_rows.saturating_sub(1));
            for (rel, (idx, spec)) in items
                .iter()
                .enumerate()
                .skip(start)
                .take(max_rows)
                .enumerate()
            {
                let st = if idx == *selected { sel_st } else { normal_st };
                let row = format!(" {}  {}", spec.command, spec.description);
                let cut = truncate_to_width_ellipsis(&row, inner_w);
                let pad = inner_w.saturating_sub(cut.width());
                lines.push(Line::from(Span::styled(
                    format!("{cut}{}", " ".repeat(pad)),
                    st,
                )));
                hits.push(HitRegion::new(
                    Rect::new(inner.x, inner.y + rel as u16, inner.width, 1),
                    HitAction::SelectPopupItem(idx),
                ));
            }
        }
        TuiPopup::FileCompletion {
            items, selected, ..
        } => {
            if items.is_empty() {
                lines.push(Line::from(Span::styled(" 正在检索工作目录文件…", muted_st)));
            } else {
                let start = selected.saturating_sub(max_rows.saturating_sub(1));
                for (rel, (idx, path)) in items
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(max_rows)
                    .enumerate()
                {
                    let st = if idx == *selected { sel_st } else { normal_st };
                    let cut = truncate_to_width_ellipsis(&format!(" {path}"), inner_w);
                    let pad = inner_w.saturating_sub(cut.width());
                    lines.push(Line::from(Span::styled(
                        format!("{cut}{}", " ".repeat(pad)),
                        st,
                    )));
                    hits.push(HitRegion::new(
                        Rect::new(inner.x, inner.y + rel as u16, inner.width, 1),
                        HitAction::SelectPopupItem(idx),
                    ));
                }
            }
        }
        TuiPopup::ResumeSession {
            query,
            items,
            selected,
        } => {
            let query = popup_preedit.unwrap_or(query);
            let prefix = " 筛选: ";
            let prefix_w = prefix.width();
            let shown = tail_slice_to_width(query, inner_w.saturating_sub(prefix_w).max(1));
            input_prefix = Some(prefix_w);
            lines.push(Line::from(Span::styled(
                format!("{prefix}{shown}"),
                Style::default()
                    .fg(palette.accent_ink.to_ratatui())
                    .bg(palette.bg_surface.to_ratatui()),
            )));
            let list_rows = max_rows.saturating_sub(1);
            if items.is_empty() {
                lines.push(Line::from(Span::styled(" 无匹配会话", muted_st)));
            } else {
                let start = selected.saturating_sub(list_rows.saturating_sub(1));
                for (rel, (idx, sess)) in items
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(list_rows)
                    .enumerate()
                {
                    let st = if idx == *selected { sel_st } else { normal_st };
                    let run_tag = if sess.running { "● " } else { "  " };
                    let cut =
                        truncate_to_width_ellipsis(&format!(" {run_tag}{}", sess.title), inner_w);
                    let pad = inner_w.saturating_sub(cut.width());
                    lines.push(Line::from(Span::styled(
                        format!("{cut}{}", " ".repeat(pad)),
                        st,
                    )));
                    hits.push(HitRegion::new(
                        Rect::new(inner.x, inner.y + 1 + rel as u16, inner.width, 1),
                        HitAction::SelectPopupItem(idx),
                    ));
                }
            }
        }
        TuiPopup::SelectModel {
            query,
            items,
            selected,
        } => {
            let query = popup_preedit.unwrap_or(query);
            let prefix = " 筛选: ";
            let prefix_w = prefix.width();
            let shown = tail_slice_to_width(query, inner_w.saturating_sub(prefix_w).max(1));
            input_prefix = Some(prefix_w);
            lines.push(Line::from(Span::styled(
                format!("{prefix}{shown}"),
                Style::default()
                    .fg(palette.accent_ink.to_ratatui())
                    .bg(palette.bg_surface.to_ratatui()),
            )));
            let list_rows = max_rows.saturating_sub(1);
            if items.is_empty() {
                lines.push(Line::from(Span::styled(" 无匹配模型", muted_st)));
            } else {
                let start = selected.saturating_sub(list_rows.saturating_sub(1));
                for (rel, (idx, m)) in items
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(list_rows)
                    .enumerate()
                {
                    let st = if idx == *selected { sel_st } else { normal_st };
                    let is_active = m.provider == active_model.0 && m.id == active_model.1;
                    let mark = if is_active {
                        "●"
                    } else if m.credential_ready {
                        "✓"
                    } else {
                        "!"
                    };
                    let active_tag = if is_active { " [当前]" } else { "" };
                    let cut = truncate_to_width_ellipsis(
                        &format!(" {mark} {}/{}{active_tag}  {}", m.provider, m.id, m.name),
                        inner_w,
                    );
                    let pad = inner_w.saturating_sub(cut.width());
                    lines.push(Line::from(Span::styled(
                        format!("{cut}{}", " ".repeat(pad)),
                        st,
                    )));
                    hits.push(HitRegion::new(
                        Rect::new(inner.x, inner.y + 1 + rel as u16, inner.width, 1),
                        HitAction::SelectPopupItem(idx),
                    ));
                }
            }
        }
        TuiPopup::SelectThinking { levels, selected } => {
            let start = selected.saturating_sub(max_rows.saturating_sub(1));
            for (rel, (idx, lv)) in levels
                .iter()
                .enumerate()
                .skip(start)
                .take(max_rows)
                .enumerate()
            {
                let is_sel = idx == *selected;
                let bg = if is_sel {
                    palette.bg_selection
                } else {
                    palette.bg_surface
                };
                let is_active = lv == active_thinking;
                let prefix = if is_active { " ● " } else { "   " };
                let suffix = if is_active { "  [当前]" } else { "" };
                let lv_color = palette.thinking_level_color(lv);
                let used = prefix.width() + lv.width() + suffix.width();
                let pad = inner_w.saturating_sub(used);
                let mut lv_st = Style::default()
                    .fg(lv_color.to_ratatui())
                    .bg(bg.to_ratatui());
                if is_sel || is_active {
                    lv_st = lv_st.add_modifier(Modifier::BOLD);
                }
                let mut row_spans = vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(if is_active {
                                lv_color.to_ratatui()
                            } else {
                                palette.text_muted.to_ratatui()
                            })
                            .bg(bg.to_ratatui()),
                    ),
                    Span::styled(lv.clone(), lv_st),
                ];
                if !suffix.is_empty() {
                    row_spans.push(Span::styled(
                        suffix,
                        Style::default()
                            .fg(palette.text_secondary.to_ratatui())
                            .bg(bg.to_ratatui()),
                    ));
                }
                if pad > 0 {
                    row_spans.push(Span::styled(
                        " ".repeat(pad),
                        Style::default().bg(bg.to_ratatui()),
                    ));
                }
                lines.push(Line::from(row_spans));
                hits.push(HitRegion::new(
                    Rect::new(inner.x, inner.y + rel as u16, inner.width, 1),
                    HitAction::SelectPopupItem(idx),
                ));
            }
        }
        TuiPopup::LogoutProvider {
            items,
            selected,
            confirming,
        } => {
            if let Some(prov) = confirming {
                lines.push(Line::from(Span::styled(
                    truncate_to_width_ellipsis(
                        &format!(
                            " 确认退出 {} ({})？按 Enter 确认，Esc 取消。",
                            prov.name, prov.id
                        ),
                        inner_w,
                    ),
                    Style::default()
                        .fg(palette.status_danger.to_ratatui())
                        .bg(palette.bg_surface.to_ratatui()),
                )));
            } else {
                let start = selected.saturating_sub(max_rows.saturating_sub(1));
                for (rel, (idx, p)) in items
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(max_rows)
                    .enumerate()
                {
                    let st = if idx == *selected { sel_st } else { normal_st };
                    let cut =
                        truncate_to_width_ellipsis(&format!(" {} ({})", p.name, p.id), inner_w);
                    let pad = inner_w.saturating_sub(cut.width());
                    lines.push(Line::from(Span::styled(
                        format!("{cut}{}", " ".repeat(pad)),
                        st,
                    )));
                    hits.push(HitRegion::new(
                        Rect::new(inner.x, inner.y + rel as u16, inner.width, 1),
                        HitAction::SelectPopupItem(idx),
                    ));
                }
            }
        }
        TuiPopup::RenameSession { draft_title } => {
            let title = popup_preedit.unwrap_or(draft_title);
            let prefix = " 新标题: ";
            let prefix_w = prefix.width();
            let shown = tail_slice_to_width(title, inner_w.saturating_sub(prefix_w).max(1));
            input_prefix = Some(prefix_w);
            lines.push(Line::from(Span::styled(
                format!("{prefix}{shown}"),
                normal_st,
            )));
        }
        TuiPopup::ConfirmOutboxDestructive { message, .. } => {
            lines.push(Line::from(Span::styled(
                truncate_to_width_ellipsis(&format!(" {message}"), inner_w),
                Style::default()
                    .fg(palette.status_warning.to_ratatui())
                    .bg(palette.bg_surface.to_ratatui()),
            )));
        }
    }

    frame.render_widget(Paragraph::new(lines), inner);
    Some((popup_rect, input_prefix.map(|prefix| (inner, prefix))))
}

fn format_compact_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let format_trimmed = |value: f64, unit: &str| -> String {
        let raw = format!("{value:.1}");
        let clean = raw.trim_end_matches(".0");
        format!("{clean} {unit}")
    };
    let b = bytes as f64;
    if b >= GB {
        format_trimmed(b / GB, "GB")
    } else if b >= MB {
        format_trimmed(b / MB, "MB")
    } else if b >= KB {
        let kb_rounded = (b / KB).round() as u64;
        if kb_rounded >= 1024 {
            "1 MB".to_owned()
        } else {
            format!("{kb_rounded} KB")
        }
    } else {
        format!("{bytes} B")
    }
}

fn tail_slice_to_width(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    if max_width <= 1 {
        return "…".to_owned();
    }
    let budget = max_width.saturating_sub(1);
    let mut used = 0usize;
    let mut start_byte = text.len();
    for (idx, ch) in text.char_indices().rev() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > budget {
            break;
        }
        used += cw;
        start_byte = idx;
    }
    format!("…{}", &text[start_byte..])
}

fn style_preedit_spans(
    text: &str,
    ps: usize,
    pe: usize,
    palette: TuiPalette,
    bg: Rgb,
) -> Vec<Span<'static>> {
    let mut pre = String::new();
    let mut mid = String::new();
    let mut post = String::new();
    let mut col = 0usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if col < ps {
            pre.push(ch);
        } else if col < pe {
            mid.push(ch);
        } else {
            post.push(ch);
        }
        col += w;
    }
    let normal = Style::default()
        .fg(palette.text_primary.to_ratatui())
        .bg(bg.to_ratatui());
    let ime_st = Style::default()
        .fg(palette.accent_ink.to_ratatui())
        .bg(bg.to_ratatui())
        .add_modifier(Modifier::UNDERLINED);
    vec![
        Span::styled(pre, normal),
        Span::styled(mid, ime_st),
        Span::styled(post, normal),
    ]
}

pub fn default_thinking_level_for_levels(levels: &[String]) -> String {
    if levels.is_empty() {
        return "off".to_owned();
    }
    if levels.iter().any(|l| l == "high") {
        return "high".to_owned();
    }
    let high_idx = ALL_THINKING_LEVELS
        .iter()
        .position(|&l| l == "high")
        .unwrap_or(4);
    for &cand in ALL_THINKING_LEVELS[..=high_idx].iter().rev() {
        if levels.iter().any(|l| l == cand) {
            return cand.to_owned();
        }
    }
    levels[0].clone()
}

fn resolve_supported_thinking_levels(
    snapshot: &ClientSnapshot,
    active_sid: Option<&str>,
    draft_model: Option<&(String, String)>,
) -> Vec<String> {
    snapshot
        .models
        .as_ref()
        .map(|m| {
            let target_model = if active_sid.is_none() {
                if let Some((prov, mid)) = draft_model {
                    m.models
                        .iter()
                        .chain(&m.catalog)
                        .find(|model| &model.provider == prov && &model.id == mid)
                        .or(m.default_model.as_ref())
                        .or(m.selected.as_ref())
                } else {
                    m.default_model.as_ref().or(m.selected.as_ref())
                }
            } else {
                m.selected.as_ref().or(m.default_model.as_ref())
            };
            if let Some(model) = target_model {
                if !model.thinking_levels.is_empty() {
                    return model.thinking_levels.clone();
                }
                if !model.reasoning {
                    return vec!["off".to_owned()];
                }
            }
            if !m.thinking_levels.is_empty() {
                m.thinking_levels.clone()
            } else {
                ALL_THINKING_LEVELS
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            }
        })
        .unwrap_or_else(|| {
            ALL_THINKING_LEVELS
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        })
}

fn resolve_active_model_labels(ctx: &TuiRenderContext<'_>) -> (String, String, String) {
    if let Some(ref m_id) = ctx.draft.selected_model_id {
        let prov = ctx.draft.selected_provider.clone().unwrap_or_default();
        let think = ctx
            .draft
            .selected_thinking_level
            .clone()
            .unwrap_or_else(|| {
                let levels = ctx
                    .snapshot
                    .models
                    .as_ref()
                    .and_then(|ms| {
                        ms.models
                            .iter()
                            .chain(&ms.catalog)
                            .find(|m| m.provider == prov && &m.id == m_id)
                            .map(|m| m.thinking_levels.as_slice())
                    })
                    .unwrap_or(&[]);
                if levels.is_empty() {
                    "high".to_owned()
                } else {
                    default_thinking_level_for_levels(levels)
                }
            });
        return (prov, m_id.clone(), think);
    }
    if let Some(ref ms) = ctx.snapshot.models {
        let sel = if ctx.active_session_id.is_none() {
            ms.default_model.as_ref().or(ms.selected.as_ref())
        } else {
            ms.selected.as_ref().or(ms.default_model.as_ref())
        };
        if let Some(sel) = sel {
            let think = ctx
                .draft
                .selected_thinking_level
                .clone()
                .or_else(|| sel.thinking_level.clone())
                .unwrap_or_else(|| {
                    if !sel.thinking_levels.is_empty() {
                        default_thinking_level_for_levels(&sel.thinking_levels)
                    } else if sel.reasoning {
                        "high".to_owned()
                    } else {
                        "off".to_owned()
                    }
                });
            return (sel.provider.clone(), sel.id.clone(), think);
        }
    }
    (String::new(), "未选择模型".to_owned(), "off".to_owned())
}

fn build_status_bar_data(
    ctx: &TuiRenderContext<'_>,
    provider: &str,
    model_id: &str,
    thinking: &str,
    spinner_frame: usize,
) -> StatusBarData {
    let running = ctx.active_session.is_some_and(|s| s.running);
    let compacting = ctx.active_session.is_some_and(|s| s.compacting);

    let ctx_usage = ctx.active_session.and_then(|s| s.context_usage.as_ref());
    let context_used_tokens = ctx_usage
        .and_then(|u| u.get("tokens").or_else(|| u.get("usedTokens")))
        .and_then(serde_json::Value::as_u64);
    let context_window_tokens = ctx_usage
        .and_then(|u| u.get("contextWindow").or_else(|| u.get("limit")))
        .and_then(serde_json::Value::as_u64);
    let context_estimated = ctx_usage
        .and_then(|u| u.get("source"))
        .and_then(serde_json::Value::as_str)
        == Some("estimated");

    let usage = ctx.active_session.and_then(|s| s.usage.as_ref());
    let tokens = usage.and_then(|u| u.get("tokens"));
    let input_tokens = tokens
        .and_then(|t| t.get("input"))
        .and_then(serde_json::Value::as_u64);
    let output_tokens = tokens
        .and_then(|t| t.get("output"))
        .and_then(serde_json::Value::as_u64);
    let cache_read_tokens = tokens
        .and_then(|t| t.get("cacheRead"))
        .and_then(serde_json::Value::as_u64);
    let cache_hit_rate = usage
        .and_then(|u| u.get("cacheHitRate"))
        .and_then(serde_json::Value::as_f64);

    let latest_assistant = ctx.active_session.and_then(|session| {
        session.messages.iter().rev().find(|message| {
            message.get("role").and_then(serde_json::Value::as_str) == Some("assistant")
        })
    });
    let aborted = !running
        && latest_assistant
            .and_then(|message| message.get("stopReason"))
            .and_then(serde_json::Value::as_str)
            == Some("aborted");
    let status_elapsed_label = ctx
        .active_session
        .and_then(|s| s.active_turn_started_ms)
        .and_then(|started| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as u64;
            let secs = now.saturating_sub(started) / 1000;
            Some(format!("{secs}s"))
        })
        .or_else(|| {
            if running {
                return None;
            }
            let work = latest_assistant?.get("work")?;
            let start = work.get("startedAt")?.as_u64()?;
            let end = work.get("endedAt")?.as_u64()?;
            Some(format!("{:.1}s", end.checked_sub(start)? as f64 / 1000.0))
        });

    StatusBarData {
        cwd: ctx.cwd.to_owned(),
        running,
        compacting,
        aborted,
        status_elapsed_label,
        context_used_tokens,
        context_window_tokens,
        context_estimated,
        model_provider: provider.to_owned(),
        model_id: model_id.to_owned(),
        thinking_level: thinking.to_owned(),
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_hit_rate,
        font_size: ctx.font_size,
        spinner_frame,
    }
}

fn filter_sessions(
    sessions: &[cst_client::SessionSummary],
    query: &str,
) -> Vec<cst_client::SessionSummary> {
    let q = query.trim();
    if q.is_empty() {
        return sessions.to_vec();
    }
    let mut scored: Vec<(u32, cst_client::SessionSummary)> = sessions
        .iter()
        .filter_map(|s| cst_search::match_query(&s.title, q).map(|m| (m.score, s.clone())))
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.into_iter().map(|(_, s)| s).collect()
}

fn filter_models(snapshot: &ClientSnapshot, query: &str) -> Vec<cst_client::ModelChoiceDto> {
    let Some(ref ms) = snapshot.models else {
        return Vec::new();
    };
    let source = if !ms.models.is_empty() {
        &ms.models
    } else {
        &ms.catalog
    };
    let q = query.trim().to_ascii_lowercase();
    let match_query = |m: &cst_client::ModelChoiceDto| {
        m.id.to_ascii_lowercase().contains(&q)
            || m.provider.to_ascii_lowercase().contains(&q)
            || m.name.to_ascii_lowercase().contains(&q)
    };
    match &ms.enabled {
        Some(enabled) => enabled
            .iter()
            .filter_map(|key| {
                source
                    .iter()
                    .find(|m| *key == format!("{}/{}", m.provider, m.id))
                    .filter(|m| match_query(m))
            })
            .cloned()
            .collect(),
        None => source.iter().filter(|m| match_query(m)).cloned().collect(),
    }
}

fn fingerprint_outbox(items: &[OutboxItem]) -> u64 {
    let mut h = 14695981039346656037u64;
    for item in items {
        for b in item.client_message_id.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(1099511628211);
        }
        let tag = match item.state {
            cst_client::OutboxItemState::CreatingSession { .. } => 1u64,
            cst_client::OutboxItemState::Sending => 2,
            cst_client::OutboxItemState::Uncertain { .. } => 3,
            cst_client::OutboxItemState::PausedStorageFull { .. } => 4,
            cst_client::OutboxItemState::Failed { .. } => 5,
            cst_client::OutboxItemState::Recovered => 6,
        };
        h ^= tag;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn count_session_user_messages(session: Option<&SessionViewSnapshot>) -> usize {
    let Some(s) = session else {
        return 0;
    };
    if !s.entries.is_empty() {
        s.entries
            .iter()
            .filter(|e| {
                e.get("message")
                    .and_then(|m| m.get("role"))
                    .and_then(serde_json::Value::as_str)
                    == Some("user")
            })
            .count()
    } else {
        s.messages
            .iter()
            .filter(|m| m.get("role").and_then(serde_json::Value::as_str) == Some("user"))
            .count()
    }
}

fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_across_a_soft_wrap_copies_the_hidden_spaces() {
        let mut engine = TuiEngine::new(20, 8);
        engine.last_conv_rect = Rect::new(0, 0, 4, 2);
        engine.cached_conv_lines =
            crate::markdown::wrap_mapped(&[Span::raw("abcd efgh")], 4, "", "")
                .into_iter()
                .enumerate()
                .map(|(i, (line, copy))| {
                    let mut conv = ConvLine::plain("message", i, line);
                    conv.copy_slice = Some(copy);
                    conv
                })
                .collect();
        let mut selection = CellSelection::start(Position::new(0, 0));
        selection.update(Position::new(3, 1));
        assert_eq!(engine.copy_selection(selection), "abcd efgh");
        selection.update(Position::new(3, 0));
        assert_eq!(engine.copy_selection(selection), "abcd");
    }

    #[test]
    fn spinner_paints_a_new_glyph_without_rebuilding_history() {
        let mut engine = TuiEngine::new(80, 20);
        let snap = ClientSnapshot::default();
        let draft = ComposerDraft::default();
        let session = SessionViewSnapshot::from_http_payload(
            serde_json::json!({
                "id": "s", "running": true, "compacting": true,
                "messages": [{"role":"user", "content":"history"}], "entries": []
            }),
            1,
        )
        .unwrap();
        let ctx = TuiRenderContext {
            snapshot: &snap,
            active_session: Some(&session),
            active_session_id: Some("s"),
            draft: &draft,
            outbox_items: &[],
            cwd: ".",
            resolved_theme: ResolvedTuiTheme::Dark,
            font_size: 16,
            animations_frozen: false,
            focused: true,
            cursor_blink_on: true,
        };
        engine.resize_and_render(80, 20, &ctx);
        let lines = engine.cached_conv_lines.as_ptr();
        let find_spinner = |engine: &TuiEngine| {
            engine.buffer().content().iter().find_map(|cell| {
                let ch = cell.symbol().chars().next()?;
                crate::conversation::BRAILLE_SPINNER
                    .contains(&ch)
                    .then_some(ch)
            })
        };
        let first = find_spinner(&engine).unwrap();
        engine.branding_started_at -= std::time::Duration::from_millis(240);
        engine.resize_and_render(80, 20, &ctx);
        assert_eq!(engine.cached_conv_lines.as_ptr(), lines);
        assert_ne!(find_spinner(&engine).unwrap(), first);
    }

    #[test]
    fn smooth_sub_row_scroll_reuses_rasterized_conv_row_buffers() {
        let mut engine = TuiEngine::new(80, 20);
        let snap = ClientSnapshot::default();
        let draft = ComposerDraft::default();
        let messages: Vec<_> = (0..25)
            .map(|i| {
                serde_json::json!({
                    "role": if i % 2 == 0 { "user" } else { "assistant" },
                    "content": format!("第 {i} 轮长对话内容用于验证高刷滚动时的行缓冲区复用")
                })
            })
            .collect();
        let session = SessionViewSnapshot::from_http_payload(
            serde_json::json!({
                "id": "s-scroll-cache",
                "running": false,
                "messages": messages,
                "entries": []
            }),
            1,
        )
        .unwrap();
        let ctx = TuiRenderContext {
            snapshot: &snap,
            active_session: Some(&session),
            active_session_id: Some("s-scroll-cache"),
            draft: &draft,
            outbox_items: &[],
            cwd: ".",
            resolved_theme: ResolvedTuiTheme::Dark,
            font_size: 16,
            animations_frozen: true,
            focused: true,
            cursor_blink_on: true,
        };
        engine.resize_and_render(80, 20, &ctx);
        let max_pos = engine.conv_max_visual_top_rows();
        assert!(max_pos > 4.0);
        engine.set_scroll_visual_pos_rows(max_pos - 2.25);
        engine.resize_and_render(80, 20, &ctx);
        let first_ptrs: HashMap<usize, *const Buffer> = engine
            .conv_visible_rows()
            .iter()
            .map(|r| (r.line_idx, Arc::as_ptr(&r.buffer)))
            .collect();
        assert!(!first_ptrs.is_empty());

        // Scroll slightly by 0.25 rows: overlapping lines must reuse the exact same Arc<Buffer>.
        engine.set_scroll_visual_pos_rows(max_pos - 2.5);
        engine.resize_and_render(80, 20, &ctx);
        let mut reused = 0usize;
        for row in engine.conv_visible_rows() {
            if let Some(&prev_ptr) = first_ptrs.get(&row.line_idx) {
                assert_eq!(Arc::as_ptr(&row.buffer), prev_ptr);
                reused += 1;
            }
        }
        assert!(
            reused >= 5,
            "expected overlapping visible rows to hit cache, got {reused}"
        );
    }

    #[test]
    fn t19_compact_file_size_drops_redundant_zero_decimals() {
        assert_eq!(format_compact_file_size(0), "0 B");
        assert_eq!(format_compact_file_size(512), "512 B");
        assert_eq!(format_compact_file_size(74 * 1024), "74 KB");
        assert_eq!(format_compact_file_size(75_900), "74 KB");
        assert_eq!(format_compact_file_size(7 * 1024), "7 KB");
        assert_eq!(format_compact_file_size(1_048_166), "1 MB");
        assert_eq!(format_compact_file_size(2 * 1024 * 1024), "2 MB");
        assert_eq!(format_compact_file_size(1_258_291), "1.2 MB");
        assert_eq!(format_compact_file_size(1024 * 1024 * 1024), "1 GB");
        assert_eq!(format_compact_file_size(1_610_612_736), "1.5 GB");
    }
}
