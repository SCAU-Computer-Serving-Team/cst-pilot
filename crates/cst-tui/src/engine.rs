use std::collections::BTreeSet;
use std::time::Instant;

use cst_client::{
    ClientSnapshot, ComposerDraft, InlineToken, MAX_TUI_FONT_SIZE, MIN_TUI_FONT_SIZE, OutboxItem,
    SessionViewSnapshot, ThemeModeDto,
};
use ratatui::Terminal;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Widget};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr;
use zeroize::Zeroizing;

use crate::backend::MemoryBackend;
use crate::branding::{BRANDING_FREEZE_AT_SECS, BrandingHeaderInput, truncate_to_width_ellipsis};
use crate::commands::{
    ALL_THINKING_LEVELS, FontCommandArg, ParsedSlashCommand, TuiPopup, build_help_text,
    filter_slash_commands, parse_slash_command,
};
use crate::conversation::{
    ConvLine, ConversationBuildInput, PendingBitlockerInfo, ScrollAnchor, build_with_cache,
};
use cst_client::bitlocker::{BitLockerRequestKind, pending_bitlocker_requests};

use crate::editor::{MAX_BITLOCKER_PASSWORD_BYTES, TuiEditor, TuiSecretBuffer};
use crate::layout_cache::BlockLayoutCache;
use crate::markdown::wrap_plain_text;
use crate::selection::{CellSelection, HitAction, HitRegion, QueueOperation};
use crate::status_bar::{StatusBarData, render_status_bar};
use crate::theme::{ResolvedTuiTheme, TuiPalette};

pub const MIN_TUI_COLS: u16 = 20;
pub const MIN_TUI_ROWS: u16 = 8;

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
    Tab,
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
    CtrlC,
    CtrlV,
    BrowseAction { reverse: bool },
    FontIncrease,
    FontDecrease,
    FontReset,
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
    NavigateTree,
    NavigateExport,
    NavigateScopedModels,
    NavigateLogin(Option<String>),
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
    fold_rev: u64,
    local_rev: u64,
    secret_len: usize,
    secret_focused: bool,
    branding_animated: bool,
    model_label: String,
    thinking_label: String,
    cwd: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PopupInputKind {
    Rename,
    Resume,
    Model,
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
    pub secret_buffer: Option<TuiSecretBuffer>,
    pub secret_focused: bool,
    pub pending_bitlocker: Option<PendingBitlockerInfo>,
    bitlocker_requests: Vec<PendingBitlockerInfo>,
    secret_target: Option<SecretTarget>,
    password_submissions: BTreeSet<SecretTarget>,
    rendered_session_id: Option<String>,
    pub scroll_mode: TuiScrollMode,
    scroll_top_line: usize,
    last_conv_viewport_rows: usize,
    last_conv_rect: Rect,
    last_editor_rect: Rect,
    last_editor_inner: Rect,
    last_popup_input: Option<(Rect, usize)>,
    last_editor_scroll: usize,
    last_editor_wrap_width: usize,
    last_branch_tip: Option<String>,
    pub selection: Option<CellSelection>,
    expanded_folds: BTreeSet<String>,
    fold_rev: u64,
    local_notices: Vec<String>,
    local_rev: u64,
    branding_started_at: Instant,
    branding_scroll_frozen: bool,
    cached_conv_key: Option<ConvCacheKey>,
    cached_conv_lines: Vec<ConvLine>,
    block_layout_cache: BlockLayoutCache,
    hit_regions: Vec<HitRegion>,
    cursor_pos: Position,
    pressed_popup_item: Option<(usize, String)>,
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
            secret_buffer: None,
            secret_focused: false,
            pending_bitlocker: None,
            bitlocker_requests: Vec::new(),
            secret_target: None,
            password_submissions: BTreeSet::new(),
            rendered_session_id: None,
            scroll_mode: TuiScrollMode::FollowBottom,
            scroll_top_line: 0,
            last_conv_viewport_rows: 1,
            last_conv_rect: Rect::default(),
            last_editor_rect: Rect::default(),
            last_editor_inner: Rect::default(),
            last_popup_input: None,
            last_editor_scroll: 0,
            last_editor_wrap_width: 80,
            last_branch_tip: None,
            selection: None,
            expanded_folds: BTreeSet::new(),
            fold_rev: 0,
            local_notices: Vec::new(),
            local_rev: 0,
            branding_started_at: Instant::now(),
            branding_scroll_frozen: false,
            cached_conv_key: None,
            cached_conv_lines: Vec::new(),
            block_layout_cache: BlockLayoutCache::default(),
            hit_regions: Vec::new(),
            cursor_pos: Position::new(0, 0),
            pressed_popup_item: None,
            focused_action: None,
            cursor_visible: false,
            local_state_rev: 1,
        }
    }

    pub fn bump_local_rev(&mut self) {
        self.local_state_rev = self.local_state_rev.wrapping_add(1);
    }

    pub fn buffer(&self) -> &Buffer {
        &self.logical_frame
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
        let (col, row) = self
            .editor
            .visual_location_for_utf16(self.last_editor_wrap_width, offset);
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
        self.editor.utf16_at_visual_location(
            self.last_editor_wrap_width,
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

    pub fn reset_session_surface(&mut self) {
        self.cancel_ime();
        self.popup_input.clear();
        self.popup_input_kind = None;
        self.zeroize_secret_input();
        self.pending_bitlocker = None;
        self.bitlocker_requests.clear();
        self.rendered_session_id = None;
        self.last_branch_tip = None;
        self.popup = None;
        self.selection = None;
        self.pressed_popup_item = None;
        self.focused_action = None;
        self.hit_regions.clear();
        self.expanded_folds.clear();
        self.cached_conv_key = None;
        self.local_notices.clear();
        self.local_rev = self.local_rev.wrapping_add(1);
        self.scroll_mode = TuiScrollMode::FollowBottom;
        self.bump_local_rev();
    }

    pub fn accepts_ime(&self) -> bool {
        !self.is_secret_input_active()
            && matches!(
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
        if self.popup_input_kind.is_none() {
            return false;
        }
        let text = self.popup_input.text().to_owned();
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
        match &self.popup {
            Some(TuiPopup::SlashCompletion { items, .. }) => !items.is_empty(),
            Some(TuiPopup::FileCompletion { items, .. }) => !items.is_empty(),
            Some(_) => false,
            None => {
                self.pending_bitlocker
                    .as_ref()
                    .is_some_and(|r| !r.is_expired())
                    || self.is_secret_input_active()
            }
        }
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
        self.local_rev = self.local_rev.wrapping_add(1);
        self.scroll_mode = TuiScrollMode::FollowBottom;
        self.bump_local_rev();
    }

    pub fn branding_frame_key(&self, has_messages: bool, frozen: bool) -> Option<u128> {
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
        let total = self.cached_conv_lines.len();
        let view_h = self.last_conv_viewport_rows.max(1);
        let max_top = total.saturating_sub(view_h);
        let cur = match self.scroll_mode {
            TuiScrollMode::FollowBottom => max_top,
            TuiScrollMode::Pinned(_) => self.scroll_top_line.min(max_top),
        };
        let next = if delta < 0 {
            cur.saturating_sub(delta.unsigned_abs())
        } else {
            cur.saturating_add(delta as usize).min(max_top)
        };
        self.scroll_top_line = next;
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

    pub fn mouse_down(&mut self, col: u16, row: u16) -> Vec<TuiAction> {
        self.pressed_popup_item = None;
        self.focused_action = None;
        if self.popup.is_some() {
            if let Some(index) = self.popup_item_at(col, row)
                && let Some(identity) = self.popup_item_identity(index)
            {
                self.pressed_popup_item = Some((index, identity));
            }
            return Vec::new();
        }
        // Check clickable hit regions first
        for region in self.hit_regions.iter().rev() {
            if region.contains(col, row) {
                return self.dispatch_hit_action(region.action.clone());
            }
        }
        if rect_contains(self.last_editor_rect, col, row) {
            self.zeroize_secret_input();
            self.selection = None;
            self.bump_local_rev();
            if rect_contains(self.last_editor_inner, col, row)
                && self.editor.click_visual_caret(
                    self.last_editor_wrap_width,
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
        let mut previous_block: Option<&str> = None;
        let top = self.last_conv_rect.y;
        let bottom = self.last_conv_rect.bottom();
        for row in start.y.max(top)..=end.y.min(bottom.saturating_sub(1)) {
            let Some(line) = self
                .cached_conv_lines
                .get(self.scroll_top_line + usize::from(row - top))
            else {
                break;
            };
            let Some(copy) = &line.copy_slice else {
                continue;
            };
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
            if previous_block.is_some()
                && !(copy.soft_continuation && previous_block == Some(line.block_id.as_str()))
            {
                out.push('\n');
            }
            out.push_str(&text);
            previous_block = Some(&line.block_id);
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
        self.bump_local_rev();
        match action {
            HitAction::CopyText(text) => vec![
                TuiAction::CopyToClipboard(text),
                TuiAction::ShowNotice("已复制到剪贴板。".to_owned()),
            ],
            HitAction::ToggleFold(id) => {
                if !self.expanded_folds.remove(&id) {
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
            HitAction::QueueItem {
                session_id,
                id,
                version,
                operation,
            } => vec![TuiAction::QueueItem {
                session_id,
                id,
                version,
                operation,
            }],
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
            HitAction::FocusEditor => {
                self.zeroize_secret_input();
                Vec::new()
            }
        }
    }

    fn focus_secret_request(&mut self, request_id: &str) {
        let Some(sid) = self.rendered_session_id.as_deref() else {
            return;
        };
        let Some(request) = self.bitlocker_requests.iter().find(|r| {
            r.request_id == request_id
                && r.kind == BitLockerRequestKind::Password
                && !r.is_expired()
        }) else {
            return;
        };
        let target = SecretTarget {
            session_id: sid.to_owned(),
            tool_call_id: request.tool_call_id.clone(),
            request_id: request.request_id.clone(),
        };
        if self.password_submissions.contains(&target) {
            return;
        }
        if self.secret_target.as_ref() != Some(&target) {
            self.zeroize_secret_input();
            self.secret_buffer = Some(TuiSecretBuffer::new(request_id));
            self.secret_target = Some(target);
        }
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
                return vec![TuiAction::UpdateFontSize(14)];
            }
            TuiKey::PageUp => {
                let step = (self.last_conv_viewport_rows / 2).max(4) as isize;
                self.scroll_lines(-step);
                return Vec::new();
            }
            TuiKey::PageDown => {
                let step = (self.last_conv_viewport_rows / 2).max(4) as isize;
                self.scroll_lines(step);
                return Vec::new();
            }
            TuiKey::CtrlC => {
                if self.is_secret_input_active() {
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
                if active_session.is_some_and(|s| s.running)
                    && let Some(sid) = active_sid
                {
                    return vec![TuiAction::AbortSession(sid.to_owned())];
                }
                return Vec::new();
            }
            TuiKey::CtrlV => {
                return vec![TuiAction::RequestClipboardPaste];
            }
            _ => {}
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
                return Vec::new();
            }
            if self.secret_focused {
                self.zeroize_secret_input();
                return Vec::new();
            }
            if self.selection.take().is_some() || self.focused_action.take().is_some() {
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

        // Active popup interception
        if self.popup.is_some() {
            return self.handle_popup_key(key, snapshot, active_sid);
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

        // Normal editor key handling
        let mut actions = Vec::new();
        let cursor_before = self.editor.cursor_byte();
        match key {
            TuiKey::ShiftEnter => {
                self.editor.insert_str("\n");
                actions.push(TuiAction::DraftMutated);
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
                if !self
                    .editor
                    .move_visual_row(self.last_editor_wrap_width, false)
                {
                    self.scroll_lines(-3);
                }
            }
            TuiKey::Down => {
                if !self
                    .editor
                    .move_visual_row(self.last_editor_wrap_width, true)
                {
                    self.scroll_lines(3);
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
        active_sid: Option<&str>,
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
            TuiKey::Enter | TuiKey::Tab => {
                return self.confirm_popup(active_sid);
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
        if !popup_fits(self.last_conv_rect)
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
            let items = filter_slash_commands(&q);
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
                if active_sid.is_none() {
                    return vec![TuiAction::ShowError(
                        "当前没有可查看分支树的会话。".to_owned(),
                    )];
                }
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::NavigateTree]
            }
            ParsedSlashCommand::Export => {
                if active_sid.is_none() {
                    return vec![TuiAction::ShowError("当前没有可导出的会话。".to_owned())];
                }
                self.editor.clear();
                vec![TuiAction::DraftMutated, TuiAction::NavigateExport]
            }
            ParsedSlashCommand::Model(q) => {
                self.editor.clear();
                let items = filter_models(snapshot, &q);
                self.popup = Some(TuiPopup::SelectModel {
                    query: q,
                    items,
                    selected: 0,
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
                        let target_model = if active_sid.is_none()
                            && let Some((ref prov, ref mid)) = draft_model
                        {
                            m.models
                                .iter()
                                .chain(&m.catalog)
                                .find(|model| &model.provider == prov && &model.id == mid)
                                .or(m.default_model.as_ref())
                                .or(m.selected.as_ref())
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
                    self.popup = Some(TuiPopup::SelectThinking {
                        levels: supported,
                        selected: 0,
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
                    return vec![TuiAction::ShowError(format!("未找到模型服务商：{id}。"))];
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
                            TuiAction::ShowError(format!("未找到已登录的服务商：{p_id}。")),
                        ];
                    }
                } else if configured.is_empty() {
                    return vec![
                        TuiAction::DraftMutated,
                        TuiAction::ShowNotice("当前没有已登录的模型服务。".to_owned()),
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
                        vec![TuiAction::DraftMutated, TuiAction::UpdateFontSize(14)]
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
        self.terminal.backend_mut().resize(w, h);
        let leaf = ctx
            .active_session
            .and_then(|session| session.leaf_id.as_deref());
        if let Some(prev_tip) = self.last_branch_tip.as_deref()
            && Some(prev_tip) != leaf
            && ctx.active_session.is_some_and(|session| {
                !session.entries.iter().any(|entry| {
                    entry.get("id").and_then(serde_json::Value::as_str) == Some(prev_tip)
                })
            })
        {
            self.reset_session_surface();
            self.block_layout_cache.branch_changed();
        }
        self.last_branch_tip = leaf.map(str::to_owned);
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
        let model_full = if model_provider.is_empty() {
            model_id.clone()
        } else {
            format!("{model_provider}/{model_id}")
        };

        // 1. Rebuild wrapped conversation lines only when cache key changes or branding is animating
        let session_rev = ctx.active_session.map(|s| s.revision).unwrap_or(0);
        let has_messages = ctx.active_session.is_some_and(|s| {
            !s.messages.is_empty() || s.streaming_assistant.is_some() || !s.active_tools.is_empty()
        });
        let branding_anim = self.is_branding_animating(has_messages, ctx.animations_frozen);
        let outbox_fp = fingerprint_outbox(ctx.outbox_items);
        let secret_len = self.secret_buffer.as_ref().map(|s| s.len()).unwrap_or(0);
        let next_key = ConvCacheKey {
            width: width_usize,
            theme: ctx.resolved_theme,
            session_id: ctx.active_session_id.map(str::to_owned),
            session_rev,
            outbox_len: ctx.outbox_items.len(),
            outbox_fingerprint: outbox_fp,
            fold_rev: self.fold_rev,
            local_rev: self.local_rev,
            secret_len,
            secret_focused: self.secret_focused,
            branding_animated: branding_anim,
            model_label: model_full.clone(),
            thinking_label: thinking_level.clone(),
            cwd: ctx.cwd.to_owned(),
        };

        if branding_anim || self.cached_conv_key.as_ref() != Some(&next_key) {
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
                    expanded_folds: &self.expanded_folds,
                    local_notices: &self.local_notices,
                    secret_buffer: self.secret_buffer.as_ref(),
                    secret_focused: self.secret_focused,
                },
                Some(&mut self.block_layout_cache),
            );
            self.cached_conv_lines = build_out.lines;
            self.pending_bitlocker = build_out.pending_bitlocker;
            self.cached_conv_key = Some(next_key);
        }

        // 2. Measure editor & auxiliary bars
        let inner_editor_w = width_usize.saturating_sub(4).max(8);
        let (wrapped_editor, (caret_col, caret_row)) = self.editor.layout_wrapped(inner_editor_w);
        let editor_content_h = wrapped_editor.len().clamp(1, 6) as u16;
        let editor_box_h = editor_content_h + 2; // top + bottom border
        let has_images_bar = !ctx.draft.images.is_empty();
        let queue_count = ctx
            .active_session
            .and_then(|s| s.queue.as_ref())
            .and_then(|q| q.get("items"))
            .and_then(serde_json::Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let aux_h = u16::from(has_images_bar) + u16::from(queue_count > 0);
        let status_h = 2u16;

        // 3. Draw into MemoryBackend via Ratatui
        let status_data = build_status_bar_data(ctx, &model_provider, &model_id, &thinking_level);
        let footer_lines = render_status_bar(width_usize, &status_data, palette);

        let mut new_hits: Vec<HitRegion> = Vec::new();
        let mut cursor_pos = Position::new(0, 0);
        let mut cursor_visible = false;
        let mut conv_rect_out = Rect::default();
        let mut editor_rect_out = Rect::default();
        let mut editor_inner_out = Rect::default();
        let mut popup_input_out = None;
        let mut editor_scroll_out = 0;

        let total_conv_lines = self.cached_conv_lines.len();
        let scroll_mode_snapshot = self.scroll_mode.clone();
        let cached_lines_ref = &self.cached_conv_lines;
        let editor_empty = self.editor.is_empty();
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
        let popup_ref = self.popup.as_ref();
        let popup_preedit = self
            .popup_input
            .is_composing()
            .then(|| self.popup_input.virtual_text());
        let popup_caret_col = self.popup_input.caret_display_width();
        let selection_ref = self.selection;
        let secret_active = self.is_secret_input_active();
        let focused = ctx.focused;
        let cursor_blink = ctx.cursor_blink_on;
        let img_count = ctx.draft.images.len();

        let mut computed_top = self.scroll_top_line;
        let mut conv_view_rows = 1usize;

        let completed = self.terminal.draw(|frame| {
            let area = frame.area();
            // Fill workspace background
            frame.render_widget(
                Block::default().style(Style::default().bg(palette.bg_workspace.to_ratatui())),
                area,
            );

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(2),
                    Constraint::Length(aux_h),
                    Constraint::Length(editor_box_h),
                    Constraint::Length(status_h),
                ])
                .split(area);

            let conv_rect = chunks[0];
            let aux_rect = chunks[1];
            let editor_rect = chunks[2];
            let footer_rect = chunks[3];
            conv_rect_out = conv_rect;
            editor_rect_out = editor_rect;
            conv_view_rows = conv_rect.height.max(1) as usize;

            // Resolve scroll top using anchor preservation
            let max_top = total_conv_lines.saturating_sub(conv_view_rows);
            let top = match &scroll_mode_snapshot {
                TuiScrollMode::FollowBottom => max_top,
                TuiScrollMode::Pinned(anchor) => {
                    let found = cached_lines_ref
                        .iter()
                        .enumerate()
                        .filter(|(_, l)| {
                            l.block_id == anchor.block_id && l.logical_offset <= anchor.line_offset
                        })
                        .max_by_key(|(_, l)| l.logical_offset)
                        .map(|(index, _)| index)
                        .or_else(|| {
                            cached_lines_ref
                                .iter()
                                .position(|l| l.block_id == anchor.block_id)
                        })
                        .unwrap_or(computed_top);
                    found.min(max_top)
                }
            };
            computed_top = top;

            // Paint visible conversation slice & collect screen-space hit regions
            let visible_end = (top + conv_view_rows).min(total_conv_lines);
            let visible_lines: Vec<Line<'static>> = cached_lines_ref[top..visible_end]
                .iter()
                .enumerate()
                .map(|(rel_y, cl)| {
                    let screen_y = conv_rect.y + (rel_y as u16);
                    for h in &cl.hits {
                        let rx = conv_rect.x.saturating_add(h.col_start);
                        let rw = h.col_end.saturating_sub(h.col_start).max(1);
                        new_hits.push(HitRegion::new(
                            Rect::new(rx, screen_y, rw, 1),
                            h.action.clone(),
                        ));
                    }
                    cl.line.clone()
                })
                .collect();
            frame.render_widget(Paragraph::new(visible_lines), conv_rect);

            // Auxiliary bar (image attachment count / queue bar)
            if aux_rect.height > 0 {
                let mut aux_lines = Vec::new();
                if has_images_bar {
                    aux_lines.push(Line::from(Span::styled(
                        truncate_to_width_ellipsis(
                            &format!(
                                " [已附带 {img_count} 张图片 · /clear-images 清除，切回桌面可预览]"
                            ),
                            width_usize,
                        ),
                        Style::default().fg(palette.accent_ink.to_ratatui()),
                    )));
                }
                if queue_count > 0 {
                    aux_lines.push(Line::from(Span::styled(
                        truncate_to_width_ellipsis(
                            &format!(" [队列中 {queue_count} 条待发消息 · Ctrl+Enter 可立即插话]"),
                            width_usize,
                        ),
                        Style::default().fg(palette.text_secondary.to_ratatui()),
                    )));
                }
                frame.render_widget(Paragraph::new(aux_lines), aux_rect);
            }

            // Editor box
            let border_color = if focused && !secret_active {
                palette.border_strong
            } else {
                palette.border_subtle
            };
            let title_label = match &skill_badge {
                Some(sk) => format!(" {sk} "),
                None => String::new(),
            };
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .title(title_label)
                .border_style(Style::default().fg(border_color.to_ratatui()))
                .style(Style::default().bg(palette.bg_workspace.to_ratatui()));
            let inner_ed = block.inner(editor_rect);
            block.render(editor_rect, frame.buffer_mut());

            let ed_scroll = caret_row.saturating_sub(inner_ed.height.saturating_sub(1) as usize);
            editor_inner_out = inner_ed;
            editor_scroll_out = ed_scroll;
            let mut ed_lines = Vec::new();
            if editor_empty {
                ed_lines.push(Line::from(Span::styled(
                    truncate_to_width_ellipsis(
                        "继续提问，或输入 / 调用命令、@ 引用文件…",
                        inner_ed.width as usize,
                    ),
                    Style::default().fg(palette.text_muted.to_ratatui()),
                )));
            } else {
                for wl in wrapped_editor
                    .iter()
                    .skip(ed_scroll)
                    .take(inner_ed.height as usize)
                {
                    if let Some((ps, pe)) = wl.preedit_cols {
                        ed_lines.push(style_preedit_line(&wl.text, ps, pe, palette));
                    } else {
                        ed_lines.push(Line::from(Span::styled(
                            wl.text.clone(),
                            Style::default().fg(palette.text_primary.to_ratatui()),
                        )));
                    }
                }
            }
            frame.render_widget(Paragraph::new(ed_lines), inner_ed);

            if !secret_active && inner_ed.width > 0 && inner_ed.height > 0 {
                let cx = inner_ed.x + (caret_col as u16).min(inner_ed.width.saturating_sub(1));
                let cy = inner_ed.y
                    + (caret_row.saturating_sub(ed_scroll) as u16)
                        .min(inner_ed.height.saturating_sub(1));
                cursor_pos = Position::new(cx, cy);
                cursor_visible = focused && cursor_blink && popup_ref.is_none();
                if cursor_visible {
                    frame.set_cursor_position(cursor_pos);
                }
            }

            // Footer 2-line adaptive status bar
            frame.render_widget(Paragraph::new(footer_lines.to_vec()), footer_rect);

            // Overlay popup anchored above editor
            if let Some(popup) = popup_ref {
                new_hits.clear();
                let geometry = render_popup_overlay(
                    frame,
                    conv_rect,
                    popup,
                    popup_preedit.as_deref(),
                    palette,
                    &mut new_hits,
                );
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
        self.logical_frame.clone_from(frame.buffer);
        extend_wide_cell_backgrounds(&mut self.logical_frame, palette.bg_selection.to_ratatui());
        self.scroll_top_line = computed_top;
        self.last_conv_viewport_rows = conv_view_rows;
        self.last_conv_rect = conv_rect_out;
        self.last_editor_rect = editor_rect_out;
        self.last_editor_inner = editor_inner_out;
        self.last_popup_input = popup_input_out;
        self.last_editor_scroll = editor_scroll_out;
        self.last_editor_wrap_width = inner_editor_w;
        self.hit_regions = new_hits;
        self.cursor_pos = cursor_pos;
        self.cursor_visible = cursor_visible;
    }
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

fn render_popup_overlay(
    frame: &mut ratatui::Frame<'_>,
    conv_rect: Rect,
    popup: &TuiPopup,
    popup_preedit: Option<&str>,
    palette: TuiPalette,
    hits: &mut Vec<HitRegion>,
) -> Option<(Rect, usize)> {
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
        .title(format!(" {} ", popup.title()))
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
        return None;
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
                let row = format!(" {:<18} {}", spec.command, spec.description);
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
            input_prefix = Some(" 筛选: ".width());
            lines.push(Line::from(Span::styled(
                truncate_to_width_ellipsis(&format!(" 筛选: {query}"), inner_w),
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
            input_prefix = Some(" 筛选: ".width());
            lines.push(Line::from(Span::styled(
                truncate_to_width_ellipsis(&format!(" 筛选: {query}"), inner_w),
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
                    let cred = if m.credential_ready { "✓" } else { "!" };
                    let cut = truncate_to_width_ellipsis(
                        &format!(" {cred} {}/{}  {}", m.provider, m.id, m.name),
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
                let st = if idx == *selected { sel_st } else { normal_st };
                let cut = truncate_to_width_ellipsis(&format!(" {lv}"), inner_w);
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
            input_prefix = Some(" 新标题: ".width());
            lines.push(Line::from(Span::styled(
                truncate_to_width_ellipsis(&format!(" 新标题: {title}"), inner_w),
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
    input_prefix.map(|prefix| (inner, prefix))
}

fn style_preedit_line(text: &str, ps: usize, pe: usize, palette: TuiPalette) -> Line<'static> {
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
    let normal = Style::default().fg(palette.text_primary.to_ratatui());
    let ime_st = Style::default()
        .fg(palette.accent_ink.to_ratatui())
        .add_modifier(Modifier::UNDERLINED);
    Line::from(vec![
        Span::styled(pre, normal),
        Span::styled(mid, ime_st),
        Span::styled(post, normal),
    ])
}

fn resolve_active_model_labels(ctx: &TuiRenderContext<'_>) -> (String, String, String) {
    if let Some(ref m_id) = ctx.draft.selected_model_id {
        let prov = ctx.draft.selected_provider.clone().unwrap_or_default();
        let think = ctx
            .draft
            .selected_thinking_level
            .clone()
            .unwrap_or_else(|| "medium".to_owned());
        return (prov, m_id.clone(), think);
    }
    if let Some(ref ms) = ctx.snapshot.models
        && let Some(sel) = ms.selected.as_ref().or(ms.default_model.as_ref())
    {
        let think = ctx
            .draft
            .selected_thinking_level
            .clone()
            .or_else(|| sel.thinking_level.clone())
            .unwrap_or_else(|| "off".to_owned());
        return (sel.provider.clone(), sel.id.clone(), think);
    }
    (String::new(), "未选择模型".to_owned(), "off".to_owned())
}

fn build_status_bar_data(
    ctx: &TuiRenderContext<'_>,
    provider: &str,
    model_id: &str,
    thinking: &str,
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
        model_provider: provider.to_owned(),
        model_id: model_id.to_owned(),
        thinking_level: thinking.to_owned(),
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_hit_rate,
        font_size: ctx.font_size,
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
        };
        h ^= tag;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}
