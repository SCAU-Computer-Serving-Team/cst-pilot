use std::ops::Range;

use cst_client::{ComposerDraft, InlineToken};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use zeroize::{Zeroize, Zeroizing};

pub use cst_client::bitlocker::RECOVERY_PASSWORD_BYTES as MAX_BITLOCKER_PASSWORD_BYTES;
use cst_client::bitlocker::{
    is_recovery_password, is_recovery_password_paste,
    is_recovery_password_separator as is_hyphen_slot,
};

/// Fixed-capacity byte-by-byte zeroizing recovery password input for TUI BitLocker cards.
/// Raw bytes never enter Ratatui `Buffer`, logs, `ComposerDraft`, or undo history.
pub struct TuiSecretBuffer {
    buf: [u8; MAX_BITLOCKER_PASSWORD_BYTES],
    is_hyphen: [bool; MAX_BITLOCKER_PASSWORD_BYTES],
    len: usize,
    pub request_id: String,
    pub error_message: Option<String>,
}

impl std::fmt::Debug for TuiSecretBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TuiSecretBuffer")
            .field("request_id", &self.request_id)
            .field("len", &self.len)
            .field("error_message", &self.error_message)
            .finish()
    }
}

impl Drop for TuiSecretBuffer {
    fn drop(&mut self) {
        self.zeroize_all();
    }
}

impl TuiSecretBuffer {
    pub fn new(request_id: impl Into<String>) -> Self {
        Self {
            buf: [0u8; MAX_BITLOCKER_PASSWORD_BYTES],
            is_hyphen: [false; MAX_BITLOCKER_PASSWORD_BYTES],
            len: 0,
            request_id: request_id.into(),
            error_message: None,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn zeroize_all(&mut self) {
        self.buf.zeroize();
        self.is_hyphen.zeroize();
        self.len = 0;
    }

    pub fn is_tail_zeroed(&self) -> bool {
        self.buf[self.len..].iter().all(|&b| b == 0)
    }

    pub fn snapshot_zeroizing_payload(
        &self,
    ) -> (Zeroizing<[u8; MAX_BITLOCKER_PASSWORD_BYTES]>, usize) {
        let mut copy = Zeroizing::new([0u8; MAX_BITLOCKER_PASSWORD_BYTES]);
        copy[..self.len].copy_from_slice(&self.buf[..self.len]);
        (copy, self.len)
    }

    pub fn take_complete_password(
        &mut self,
    ) -> Option<(Zeroizing<[u8; MAX_BITLOCKER_PASSWORD_BYTES]>, usize)> {
        if !is_recovery_password(&self.buf[..self.len]) {
            self.error_message = Some("请输入完整的八组六位数字恢复密码。".to_owned());
            return None;
        }
        let payload = self.snapshot_zeroizing_payload();
        self.zeroize_all();
        Some(payload)
    }

    pub fn push_ascii_byte(&mut self, byte: u8) -> bool {
        if self.len >= MAX_BITLOCKER_PASSWORD_BYTES {
            return false;
        }
        if byte.is_ascii_digit() {
            if is_hyphen_slot(self.len) && self.len + 1 < MAX_BITLOCKER_PASSWORD_BYTES {
                self.buf[self.len] = b'-';
                self.is_hyphen[self.len] = true;
                self.len += 1;
            }
            if self.len < MAX_BITLOCKER_PASSWORD_BYTES {
                self.buf[self.len] = byte;
                self.is_hyphen[self.len] = false;
                self.len += 1;
                self.error_message = None;
                return true;
            }
            false
        } else if byte == b'-' {
            if is_hyphen_slot(self.len) {
                self.buf[self.len] = b'-';
                self.is_hyphen[self.len] = true;
                self.len += 1;
                self.error_message = None;
                return true;
            }
            false
        } else {
            self.error_message = Some("仅允许输入数字与连字符。".to_owned());
            false
        }
    }

    pub fn backspace(&mut self) {
        if self.len == 0 {
            return;
        }
        let last = self.len - 1;
        self.buf[last].zeroize();
        self.is_hyphen[last] = false;
        self.len -= 1;
        if self.len > 0 && self.is_hyphen[self.len - 1] && is_hyphen_slot(self.len - 1) {
            let h = self.len - 1;
            self.buf[h].zeroize();
            self.is_hyphen[h] = false;
            self.len -= 1;
        }
        self.error_message = None;
    }

    pub fn try_paste_str(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        if !is_recovery_password_paste(trimmed.as_bytes()) {
            self.error_message = Some("请粘贴完整的八组六位数字恢复密码。".to_owned());
            return false;
        }
        self.zeroize_all();
        if trimmed.len() == 48 {
            for b in trimmed.bytes() {
                self.push_ascii_byte(b);
            }
            return true;
        }
        for (idx, b) in trimmed.bytes().enumerate() {
            self.buf[idx] = b;
            self.is_hyphen[idx] = b == b'-';
            self.len += 1;
        }
        self.error_message = None;
        true
    }

    /// Generates display mask (`•` and `-`) solely from `len` and `is_hyphen`, never reading `buf`.
    pub fn masked_display(&self) -> String {
        let mut out = String::with_capacity(self.len * 3);
        for idx in 0..self.len {
            if self.is_hyphen[idx] {
                out.push('-');
            } else {
                out.push('•');
            }
        }
        out
    }
}

/// Active Windows IME composition string rendered inline with underline at the editor caret.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImePreedit {
    pub text: String,
    /// Caret byte offset inside `text` (if reported by IME).
    pub cursor_byte: usize,
    replacement: Range<usize>,
    selection_utf16: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorPrefixKind {
    SkillBadge,
    ImagePath,
    Space,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorInlinePrefixSpan {
    pub text: String,
    pub kind: EditorPrefixKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedEditorLine {
    pub text: String,
    /// Non-editable inline prefix slices on this wrapped line (`(byte_start, byte_end, kind)`).
    pub prefix_ranges: Vec<(usize, usize, EditorPrefixKind)>,
    /// Byte offset inside `text` where editable body content begins on this wrapped line.
    pub body_byte_start: usize,
    /// Visual start/end column range of preedit text inside this line, if any.
    pub preedit_cols: Option<(usize, usize)>,
}

/// Pure Rust multi-line UTF-8 editor with IME preedit support and bidirectional `ComposerDraft` sync.
#[derive(Debug, Clone, Default)]
pub struct TuiEditor {
    text: String,
    /// Caret position as a UTF-8 byte offset within `text` (always on a char/grapheme boundary).
    cursor_byte: usize,
    all_selected: bool,
    preedit: Option<ImePreedit>,
    skill_token: Option<InlineToken>,
    compact_token: bool,
    draft_model: Option<(String, String)>,
    /// Tracks `WorkspaceState::draft_edit_revision` to detect external draft updates (409 restore, queue edit).
    pub last_synced_edit_rev: u64,
}

impl TuiEditor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor_byte(&self) -> usize {
        self.cursor_byte
    }

    pub fn cursor_char_offset(&self) -> usize {
        self.text[..self.cursor_byte].chars().count()
    }

    pub fn cursor_utf16_offset(&self) -> usize {
        self.text[..self.cursor_byte].encode_utf16().count()
    }

    pub fn preedit(&self) -> Option<&ImePreedit> {
        self.preedit.as_ref()
    }

    pub fn is_composing(&self) -> bool {
        self.preedit.as_ref().is_some_and(|p| !p.text.is_empty())
    }

    pub fn skill_token(&self) -> Option<&InlineToken> {
        self.skill_token.as_ref()
    }

    pub fn set_skill_token(&mut self, token: Option<InlineToken>) {
        self.skill_token = token;
    }

    pub fn has_compact_token(&self) -> bool {
        self.compact_token
    }

    pub fn set_compact_token(&mut self, enabled: bool) {
        self.compact_token = enabled;
    }

    pub fn draft_model(&self) -> Option<(&str, &str)> {
        self.draft_model
            .as_ref()
            .map(|(provider, model_id)| (provider.as_str(), model_id.as_str()))
    }

    pub fn set_draft_model(&mut self, model: Option<(String, String)>) {
        self.draft_model = model;
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.preedit.is_none()
            && self.skill_token.is_none()
            && !self.compact_token
    }

    pub fn clear(&mut self) {
        self.clear_text();
        self.skill_token = None;
        self.compact_token = false;
    }

    pub fn clear_text(&mut self) {
        self.text.clear();
        self.cursor_byte = 0;
        self.all_selected = false;
        self.preedit = None;
    }

    pub fn select_all(&mut self) -> bool {
        self.preedit = None;
        if self.text.is_empty() {
            self.all_selected = false;
            return false;
        }
        self.all_selected = true;
        self.cursor_byte = self.text.len();
        true
    }

    pub fn is_all_selected(&self) -> bool {
        self.all_selected && self.preedit.is_none() && !self.text.is_empty()
    }

    pub fn clear_selection(&mut self) {
        self.all_selected = false;
    }

    pub fn set_text_and_cursor_char(&mut self, text: String, cursor_char: usize) {
        self.text = text;
        self.cursor_byte = char_offset_to_byte(&self.text, cursor_char);
        self.all_selected = false;
        self.preedit = None;
    }

    pub fn sync_from_draft(&mut self, draft: &ComposerDraft, edit_rev: u64) {
        self.text = draft.text.clone();
        self.all_selected = false;
        self.cursor_byte = char_offset_to_byte(&self.text, draft.cursor_char_offset);
        self.preedit = None;
        self.skill_token = draft
            .tokens
            .iter()
            .find(|t| matches!(t, InlineToken::Command { name, .. } if name.starts_with("/skill:")))
            .cloned();
        self.compact_token = draft
            .tokens
            .iter()
            .any(|t| matches!(t, InlineToken::Command { name, .. } if name == "/compact"));
        self.draft_model = draft
            .selected_provider
            .as_ref()
            .zip(draft.selected_model_id.as_ref())
            .map(|(p, m)| (p.clone(), m.clone()));
        self.last_synced_edit_rev = edit_rev;
    }

    pub fn write_to_draft(&self, draft: &mut ComposerDraft) {
        draft.text = self.text.clone();
        draft.cursor_char_offset = self.cursor_char_offset();
        draft.tokens.retain(|t| {
            !matches!(
                t,
                InlineToken::Command { name, .. } if name.starts_with("/skill:") || name == "/compact"
            )
        });
        if self.compact_token {
            draft.tokens.insert(
                0,
                InlineToken::Command {
                    raw: "/compact".to_owned(),
                    name: "/compact".to_owned(),
                },
            );
        }
        if let Some(tok) = &self.skill_token {
            draft.tokens.insert(0, tok.clone());
        }
    }

    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if self.all_selected {
            self.clear_text();
        }
        let clean = s.replace("\r\n", "\n").replace('\r', "\n");
        self.preedit = None;
        self.text.insert_str(self.cursor_byte, &clean);
        self.cursor_byte += clean.len();
    }

    pub fn set_preedit(&mut self, text: String, cursor_byte: usize) {
        let caret = text[..clamp_char_boundary(&text, cursor_byte)]
            .encode_utf16()
            .count();
        self.mark_utf16(None, &text, Some(caret..caret));
    }

    pub fn commit_preedit(&mut self, committed: &str) {
        self.replace_ime_text(None, committed);
    }

    /// Text services see the marked string in place of its committed replacement range.
    pub fn caret_display_width(&self) -> usize {
        let text = self.virtual_text();
        let byte = utf16_offset_to_byte(&text, self.selected_utf16_range().end);
        text[..byte].width()
    }

    pub fn virtual_text(&self) -> String {
        let mut text = self.text.clone();
        if let Some(preedit) = &self.preedit {
            text.replace_range(preedit.replacement.clone(), &preedit.text);
        }
        text
    }

    pub fn marked_utf16_range(&self) -> Option<Range<usize>> {
        let p = self.preedit.as_ref()?;
        let start = self.text[..p.replacement.start].encode_utf16().count();
        Some(start..start + p.text.encode_utf16().count())
    }

    pub fn selected_utf16_range(&self) -> Range<usize> {
        if let Some(p) = &self.preedit {
            let start = self.text[..p.replacement.start].encode_utf16().count();
            start + p.selection_utf16.start..start + p.selection_utf16.end
        } else if self.is_all_selected() {
            0..self.text.encode_utf16().count()
        } else {
            let cursor = self.cursor_utf16_offset();
            cursor..cursor
        }
    }

    pub fn text_for_utf16_range(&self, range: Range<usize>) -> (String, Range<usize>) {
        let text = self.virtual_text();
        let bytes = utf16_range_to_bytes(&text, range);
        let start = text[..bytes.start].encode_utf16().count();
        let value = text[bytes].to_owned();
        let end = start + value.encode_utf16().count();
        (value, start..end)
    }

    fn ime_replacement_range(&self, range: Option<Range<usize>>) -> Range<usize> {
        let Some(range) = range else {
            return if let Some(p) = &self.preedit {
                p.replacement.clone()
            } else if self.is_all_selected() {
                0..self.text.len()
            } else {
                self.cursor_byte..self.cursor_byte
            };
        };
        let bytes = utf16_range_to_bytes(&self.virtual_text(), range);
        let Some(p) = &self.preedit else {
            return bytes;
        };
        let start = p.replacement.start;
        let marked_end = start + p.text.len();
        let translate = |offset: usize, end: bool| {
            if offset <= start {
                offset
            } else if offset >= marked_end {
                p.replacement.end + offset - marked_end
            } else if end {
                p.replacement.end
            } else {
                start
            }
        };
        translate(bytes.start, false)..translate(bytes.end, true)
    }

    pub fn mark_utf16(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
    ) {
        if text.is_empty() {
            self.cancel_preedit();
            return;
        }
        let replacement = self.ime_replacement_range(range);
        let len = text.encode_utf16().count();
        let bytes = utf16_range_to_bytes(text, selection.unwrap_or(len..len));
        self.preedit = Some(ImePreedit {
            text: text.to_owned(),
            cursor_byte: bytes.end,
            replacement,
            selection_utf16: text[..bytes.start].encode_utf16().count()
                ..text[..bytes.end].encode_utf16().count(),
        });
    }

    /// Returns whether committed text or its caret changed. Windows drops a mark by replacing
    /// that exact virtual range with empty text; that operation must leave the draft untouched.
    pub fn replace_ime_text(&mut self, range: Option<Range<usize>>, replacement: &str) -> bool {
        if replacement.is_empty()
            && let Some(marked) = self.marked_utf16_range()
            && range.as_ref().is_none_or(|range| *range == marked)
        {
            self.cancel_preedit();
            return false;
        }
        let bytes = self.ime_replacement_range(range);
        let clean = replacement.replace("\r\n", "\n").replace('\r', "\n");
        let changed =
            self.text[bytes.clone()] != clean || self.cursor_byte != bytes.start + clean.len();
        self.replace_byte_range(bytes.start, bytes.end, &clean);
        changed
    }

    pub fn cancel_preedit(&mut self) -> bool {
        self.preedit.take().is_some()
    }

    pub fn replace_utf16_range(&mut self, range: std::ops::Range<usize>, replacement: &str) {
        let start = utf16_offset_to_byte(&self.text, range.start);
        let end = utf16_offset_to_byte(&self.text, range.end).max(start);
        let clean = replacement.replace("\r\n", "\n").replace('\r', "\n");
        self.replace_byte_range(start, end, &clean);
    }

    pub fn replace_byte_range(&mut self, start: usize, end: usize, replacement: &str) {
        let s = clamp_char_boundary(&self.text, start);
        let e = clamp_char_boundary(&self.text, end).max(s);
        self.text.replace_range(s..e, replacement);
        self.cursor_byte = s + replacement.len();
        self.clear_selection();
        self.preedit = None;
    }

    pub fn backspace(&mut self) -> bool {
        self.preedit = None;
        if self.all_selected && !self.text.is_empty() {
            self.clear_text();
            return true;
        }
        self.all_selected = false;
        if self.cursor_byte == 0 {
            if self.skill_token.take().is_some() {
                return true;
            }
            if self.compact_token {
                self.compact_token = false;
                return true;
            }
            return false;
        }
        let prev = prev_grapheme_boundary(&self.text, self.cursor_byte);
        self.text.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        true
    }

    pub fn delete_word_backward(&mut self) -> bool {
        self.preedit = None;
        if self.all_selected && !self.text.is_empty() {
            self.clear_text();
            return true;
        }
        self.all_selected = false;
        if self.cursor_byte == 0 {
            if self.skill_token.take().is_some() {
                return true;
            }
            if self.compact_token {
                self.compact_token = false;
                return true;
            }
            return false;
        }
        let prev = prev_word_boundary(&self.text, self.cursor_byte);
        if prev == self.cursor_byte {
            return false;
        }
        self.text.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        true
    }

    pub fn delete_word_forward(&mut self) -> bool {
        self.preedit = None;
        if self.all_selected && !self.text.is_empty() {
            self.clear_text();
            return true;
        }
        self.all_selected = false;
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        let next = next_word_boundary(&self.text, self.cursor_byte);
        if next == self.cursor_byte {
            return false;
        }
        self.text.drain(self.cursor_byte..next);
        true
    }

    /// Deletes from the cursor back to the start of the current line (`Ctrl+U`).
    /// When already at column 0 of a subsequent line, deletes the preceding newline.
    pub fn delete_to_line_start(&mut self) -> bool {
        self.preedit = None;
        if self.all_selected && !self.text.is_empty() {
            self.clear_text();
            return true;
        }
        self.all_selected = false;
        if self.cursor_byte == 0 {
            if self.skill_token.take().is_some() {
                return true;
            }
            if self.compact_token {
                self.compact_token = false;
                return true;
            }
            return false;
        }
        let line_start = self.text[..self.cursor_byte]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        if line_start == self.cursor_byte {
            let nl = line_start - 1;
            self.text.drain(nl..self.cursor_byte);
            self.cursor_byte = nl;
            return true;
        }
        self.text.drain(line_start..self.cursor_byte);
        self.cursor_byte = line_start;
        true
    }

    /// Deletes from the cursor forward to the end of the current line (`Ctrl+K`).
    /// When already at the end of a line before `\n`, deletes that newline.
    pub fn delete_to_line_end(&mut self) -> bool {
        self.preedit = None;
        if self.all_selected && !self.text.is_empty() {
            self.clear_text();
            return true;
        }
        self.all_selected = false;
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        let line_end = self.text[self.cursor_byte..]
            .find('\n')
            .map(|rel| self.cursor_byte + rel)
            .unwrap_or(self.text.len());
        if line_end == self.cursor_byte {
            self.text.drain(self.cursor_byte..self.cursor_byte + 1);
            return true;
        }
        self.text.drain(self.cursor_byte..line_end);
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        self.preedit = None;
        if self.all_selected && !self.text.is_empty() {
            self.clear_text();
            return true;
        }
        self.all_selected = false;
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        let next = next_grapheme_boundary(&self.text, self.cursor_byte);
        self.text.drain(self.cursor_byte..next);
        true
    }

    pub fn move_left(&mut self) {
        if self.all_selected {
            self.all_selected = false;
            self.cursor_byte = 0;
            return;
        }
        self.cursor_byte = prev_grapheme_boundary(&self.text, self.cursor_byte);
    }

    pub fn move_right(&mut self) {
        if self.all_selected {
            self.all_selected = false;
            self.cursor_byte = self.text.len();
            return;
        }
        self.cursor_byte = next_grapheme_boundary(&self.text, self.cursor_byte);
    }

    pub fn move_word_left(&mut self) {
        self.all_selected = false;
        self.cursor_byte = prev_word_boundary(&self.text, self.cursor_byte);
    }

    pub fn move_word_right(&mut self) {
        self.all_selected = false;
        self.cursor_byte = next_word_boundary(&self.text, self.cursor_byte);
    }

    pub fn move_home(&mut self) {
        self.all_selected = false;
        let line_start = self.text[..self.cursor_byte]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        self.cursor_byte = line_start;
    }

    pub fn move_end(&mut self) {
        self.all_selected = false;
        let line_end = self.text[self.cursor_byte..]
            .find('\n')
            .map(|rel| self.cursor_byte + rel)
            .unwrap_or(self.text.len());
        self.cursor_byte = line_end;
    }

    pub fn move_doc_start(&mut self) {
        self.all_selected = false;
        self.cursor_byte = 0;
    }

    pub fn move_doc_end(&mut self) {
        self.all_selected = false;
        self.cursor_byte = self.text.len();
    }

    pub fn move_up(&mut self) -> bool {
        self.all_selected = false;
        let Some(prev_nl) = self.text[..self.cursor_byte].rfind('\n') else {
            return false;
        };
        let col_w = self.text[(prev_nl + 1)..self.cursor_byte].width();
        let target_start = self.text[..prev_nl].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let target_line = &self.text[target_start..prev_nl];
        self.cursor_byte = target_start + byte_offset_for_display_col(target_line, col_w);
        true
    }

    pub fn move_down(&mut self) -> bool {
        self.all_selected = false;
        let Some(next_nl_rel) = self.text[self.cursor_byte..].find('\n') else {
            return false;
        };
        let cur_start = self.text[..self.cursor_byte]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let col_w = self.text[cur_start..self.cursor_byte].width();
        let next_start = self.cursor_byte + next_nl_rel + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map(|r| next_start + r)
            .unwrap_or(self.text.len());
        let next_line = &self.text[next_start..next_end];
        self.cursor_byte = next_start + byte_offset_for_display_col(next_line, col_w);
        true
    }

    fn visual_carets_with_prefix(&self, width: usize, prefix: &str) -> Vec<(usize, usize, usize)> {
        let limit = width.max(4);
        let mut carets = Vec::new();
        let mut col = 0usize;
        let mut row = 0usize;
        for glyph in prefix.graphemes(true) {
            if glyph == "\n" {
                col = 0;
                row += 1;
                continue;
            }
            let cells = glyph.width();
            if cells > 0 && col > 0 && col + cells > limit {
                row += 1;
                col = 0;
            }
            col += cells;
        }
        for (byte, glyph) in self.text.grapheme_indices(true) {
            let cells = glyph.width();
            if glyph != "\n" && cells > 0 && col > 0 && col + cells > limit {
                row += 1;
                col = 0;
            }
            carets.push((byte, col.min(limit - 1), row));
            if glyph == "\n" {
                col = 0;
                row += 1;
            } else {
                col += cells;
            }
        }
        carets.push((self.text.len(), col.min(limit - 1), row));
        carets
    }

    pub fn visual_location_for_utf16(&self, width: usize, offset: usize) -> (usize, usize) {
        self.visual_location_for_utf16_with_prefix(width, "", offset)
    }

    pub fn visual_location_for_utf16_with_prefix(
        &self,
        width: usize,
        prefix: &str,
        offset: usize,
    ) -> (usize, usize) {
        let mut virtual_editor = Self::new();
        virtual_editor.text = self.virtual_text();
        let bytes = utf16_range_to_bytes(&virtual_editor.text, offset..offset);
        virtual_editor
            .visual_carets_with_prefix(width, prefix)
            .into_iter()
            .take_while(|(byte, _, _)| *byte <= bytes.start)
            .last()
            .map_or((0, 0), |(_, col, row)| (col, row))
    }

    pub fn utf16_at_visual_location(&self, width: usize, col: usize, row: usize) -> Option<usize> {
        self.utf16_at_visual_location_with_prefix(width, "", col, row)
    }

    pub fn utf16_at_visual_location_with_prefix(
        &self,
        width: usize,
        prefix: &str,
        col: usize,
        row: usize,
    ) -> Option<usize> {
        let virtual_editor = Self {
            text: self.virtual_text(),
            ..Self::default()
        };
        let (byte, _, _) = virtual_editor
            .visual_carets_with_prefix(width, prefix)
            .into_iter()
            .filter(|(_, _, y)| *y == row)
            .min_by_key(|(_, x, _)| x.abs_diff(col))?;
        Some(virtual_editor.text[..byte].encode_utf16().count())
    }

    pub fn move_visual_row(&mut self, width: usize, down: bool) -> bool {
        self.move_visual_row_with_prefix(width, "", down)
    }

    pub fn move_visual_row_with_prefix(&mut self, width: usize, prefix: &str, down: bool) -> bool {
        self.clear_selection();
        let carets = self.visual_carets_with_prefix(width, prefix);
        let Some((_, col, row)) = carets
            .iter()
            .find(|(at, _, _)| *at == self.cursor_byte)
            .copied()
        else {
            return false;
        };
        let target = if down {
            row.checked_add(1)
        } else {
            row.checked_sub(1)
        };
        let Some(target) = target else {
            return false;
        };
        self.move_to_visual_caret(&carets, target, col)
    }

    pub fn click_visual_caret(&mut self, width: usize, row: usize, col: usize) -> bool {
        self.click_visual_caret_with_prefix(width, "", row, col)
    }

    pub fn click_visual_caret_with_prefix(
        &mut self,
        width: usize,
        prefix: &str,
        row: usize,
        col: usize,
    ) -> bool {
        self.cancel_preedit();
        self.clear_selection();
        let carets = self.visual_carets_with_prefix(width, prefix);
        if self.move_to_visual_caret(&carets, row, col) {
            return true;
        }
        // Clicking on a wrapped prefix-only row before editable text starts snaps cleanly to byte 0.
        if let Some((first_byte, _, first_row)) = carets.first().copied()
            && row < first_row
        {
            self.cursor_byte = first_byte;
            return true;
        }
        false
    }

    fn move_to_visual_caret(
        &mut self,
        carets: &[(usize, usize, usize)],
        target: usize,
        col: usize,
    ) -> bool {
        if let Some((byte, _, _)) = carets
            .iter()
            .filter(|(_, _, row)| *row == target)
            .min_by_key(|(_, x, _)| x.abs_diff(col))
        {
            self.cursor_byte = *byte;
            true
        } else {
            false
        }
    }

    /// Detects a leading `/...` slash query when caret is in the first line before whitespace.
    pub fn active_slash_query(&self) -> Option<(usize, usize, String)> {
        if self.is_composing() {
            return None;
        }
        let before = &self.text[..self.cursor_byte];
        if before.contains('\n') {
            return None;
        }
        let trimmed_start = before.len() - before.trim_start().len();
        let slice = &before[trimmed_start..];
        if !slice.starts_with('/') || slice.contains(char::is_whitespace) {
            return None;
        }
        Some((trimmed_start, self.cursor_byte, slice.to_owned()))
    }

    /// Detects an inline `@...` file reference query immediately preceding the caret.
    pub fn active_file_query(&self) -> Option<(usize, usize, String)> {
        if self.is_composing() {
            return None;
        }
        let before = &self.text[..self.cursor_byte];
        let at_idx = before.rfind('@')?;
        if at_idx > 0 {
            let prev = before[..at_idx].chars().next_back()?;
            if !prev.is_whitespace() {
                return None;
            }
        }
        let query = &before[(at_idx + 1)..];
        if query.contains(char::is_whitespace) || query.contains('\n') {
            return None;
        }
        Some((at_idx, self.cursor_byte, query.to_owned()))
    }

    /// Soft-wraps the editor text (including active IME preedit) to `max_width` columns
    /// and returns `(wrapped_lines, (caret_col, caret_row))`.
    pub fn layout_wrapped(&self, max_width: usize) -> (Vec<WrappedEditorLine>, (usize, usize)) {
        self.layout_wrapped_with_prefix(max_width, &[])
    }

    /// Soft-wraps non-editable inline prefix tokens (skill badge + attachment image paths)
    /// followed seamlessly by editable body text and active IME preedit (`IoYJe > a5CiT`).
    pub fn layout_wrapped_with_prefix(
        &self,
        max_width: usize,
        prefix_spans: &[EditorInlinePrefixSpan],
    ) -> (Vec<WrappedEditorLine>, (usize, usize)) {
        let limit = max_width.max(4);
        let preedit_str = self.preedit.as_ref().map(|p| p.text.as_str()).unwrap_or("");
        let preedit_caret = self.preedit.as_ref().map(|p| p.cursor_byte).unwrap_or(0);

        let replacement = self
            .preedit
            .as_ref()
            .map_or(self.cursor_byte..self.cursor_byte, |p| {
                p.replacement.clone()
            });
        let before = &self.text[..replacement.start];
        let after = &self.text[replacement.end..];
        let pre_before = &preedit_str[..preedit_caret.min(preedit_str.len())];
        let pre_after = &preedit_str[preedit_caret.min(preedit_str.len())..];

        let mut lines: Vec<WrappedEditorLine> = Vec::new();
        let mut cur = String::new();
        let mut cur_w = 0usize;
        let mut cur_prefix_ranges: Vec<(usize, usize, EditorPrefixKind)> = Vec::new();
        let mut cur_body_start: Option<usize> = None;
        let mut preedit_start_col: Option<usize> = None;
        let mut preedit_end_col: Option<usize> = None;

        #[allow(clippy::too_many_arguments)]
        let flush = |lines: &mut Vec<WrappedEditorLine>,
                     cur: &mut String,
                     cur_w: &mut usize,
                     prefix_ranges: &mut Vec<(usize, usize, EditorPrefixKind)>,
                     body_start: &mut Option<usize>,
                     ps: &mut Option<usize>,
                     pe: &mut Option<usize>| {
            let preedit_cols = match (*ps, *pe) {
                (Some(s), Some(e)) if e > s => Some((s, e)),
                _ => None,
            };
            let body_byte_start = body_start.unwrap_or(cur.len());
            lines.push(WrappedEditorLine {
                text: std::mem::take(cur),
                prefix_ranges: std::mem::take(prefix_ranges),
                body_byte_start,
                preedit_cols,
            });
            *cur_w = 0;
            *body_start = None;
            *ps = None;
            *pe = None;
        };

        for pspan in prefix_spans {
            for glyph in pspan.text.graphemes(true) {
                if glyph == "\n" {
                    flush(
                        &mut lines,
                        &mut cur,
                        &mut cur_w,
                        &mut cur_prefix_ranges,
                        &mut cur_body_start,
                        &mut preedit_start_col,
                        &mut preedit_end_col,
                    );
                    continue;
                }
                let cw = glyph.width();
                if cw > 0 && cur_w + cw > limit && cur_w > 0 {
                    flush(
                        &mut lines,
                        &mut cur,
                        &mut cur_w,
                        &mut cur_prefix_ranges,
                        &mut cur_body_start,
                        &mut preedit_start_col,
                        &mut preedit_end_col,
                    );
                }
                let start_b = cur.len();
                cur.push_str(glyph);
                let end_b = cur.len();
                cur_w += cw;
                if let Some(last) = cur_prefix_ranges.last_mut()
                    && last.2 == pspan.kind
                    && last.1 == start_b
                {
                    last.1 = end_b;
                } else {
                    cur_prefix_ranges.push((start_b, end_b, pspan.kind));
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        let push_segment = |seg: &str,
                            is_preedit: bool,
                            lines: &mut Vec<WrappedEditorLine>,
                            cur: &mut String,
                            cur_w: &mut usize,
                            prefix_ranges: &mut Vec<(usize, usize, EditorPrefixKind)>,
                            body_start: &mut Option<usize>,
                            ps: &mut Option<usize>,
                            pe: &mut Option<usize>| {
            for glyph in seg.graphemes(true) {
                if glyph == "\n" {
                    flush(lines, cur, cur_w, prefix_ranges, body_start, ps, pe);
                    continue;
                }
                let cw = glyph.width();
                if cw > 0 && *cur_w + cw > limit && *cur_w > 0 {
                    flush(lines, cur, cur_w, prefix_ranges, body_start, ps, pe);
                }
                if body_start.is_none() {
                    *body_start = Some(cur.len());
                }
                if is_preedit && ps.is_none() {
                    *ps = Some(*cur_w);
                }
                cur.push_str(glyph);
                *cur_w += cw;
                if is_preedit {
                    *pe = Some(*cur_w);
                }
            }
        };

        push_segment(
            before,
            false,
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut cur_prefix_ranges,
            &mut cur_body_start,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );
        push_segment(
            pre_before,
            true,
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut cur_prefix_ranges,
            &mut cur_body_start,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );

        let next_glyph = pre_after
            .graphemes(true)
            .next()
            .or_else(|| after.graphemes(true).next());
        let caret_pos = if let Some(ng) = next_glyph
            && ng != "\n"
            && ng.width() > 0
            && cur_w > 0
            && cur_w + ng.width() > limit
        {
            (0, lines.len() + 1)
        } else {
            (cur_w.min(limit.saturating_sub(1)), lines.len())
        };

        push_segment(
            pre_after,
            true,
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut cur_prefix_ranges,
            &mut cur_body_start,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );
        push_segment(
            after,
            false,
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut cur_prefix_ranges,
            &mut cur_body_start,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );

        flush(
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut cur_prefix_ranges,
            &mut cur_body_start,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );

        (lines, caret_pos)
    }
}

fn char_offset_to_byte(text: &str, char_offset: usize) -> usize {
    text.char_indices()
        .nth(char_offset)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len())
}

fn utf16_offset_to_byte(text: &str, utf16_offset: usize) -> usize {
    let mut acc = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if acc >= utf16_offset {
            return byte_idx;
        }
        acc += ch.len_utf16();
    }
    text.len()
}

fn utf16_range_to_bytes(text: &str, range: Range<usize>) -> Range<usize> {
    let mut units = 0;
    let mut start = text.len();
    for (byte, ch) in text.char_indices() {
        if units + ch.len_utf16() > range.start {
            start = byte;
            break;
        }
        units += ch.len_utf16();
    }
    let end = if range.end <= range.start {
        start
    } else {
        utf16_offset_to_byte(text, range.end)
    };
    start..end.max(start)
}

fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn prev_grapheme_boundary(text: &str, byte_idx: usize) -> usize {
    let mut last = 0usize;
    for (idx, _) in text.grapheme_indices(true) {
        if idx >= byte_idx {
            break;
        }
        last = idx;
    }
    last
}

fn next_grapheme_boundary(text: &str, byte_idx: usize) -> usize {
    for (idx, g) in text.grapheme_indices(true) {
        if idx >= byte_idx {
            return idx + g.len();
        }
    }
    text.len()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Whitespace,
    AsciiWord,
    Cjk,
    Punct,
}

fn classify_word_char(ch: char) -> WordClass {
    if ch.is_whitespace() {
        WordClass::Whitespace
    } else if ch.is_ascii_alphanumeric() || ch == '_' {
        WordClass::AsciiWord
    } else if ch.is_ascii_punctuation()
        || matches!(
            ch,
            '。' | '，'
                | '、'
                | '：'
                | '；'
                | '！'
                | '？'
                | '（'
                | '）'
                | '《'
                | '》'
                | '「'
                | '」'
                | '【'
                | '】'
        )
    {
        WordClass::Punct
    } else {
        WordClass::Cjk
    }
}

pub(crate) fn prev_word_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = clamp_char_boundary(text, byte_idx);
    if i == 0 {
        return 0;
    }
    if let Some((pos, '\n')) = text[..i].char_indices().next_back() {
        return pos;
    }
    // Skip trailing horizontal whitespace on the current line first.
    let mut skipped_space = false;
    while i > 0 {
        let Some((pos, ch)) = text[..i].char_indices().next_back() else {
            break;
        };
        if ch != '\n' && classify_word_char(ch) == WordClass::Whitespace {
            i = pos;
            skipped_space = true;
        } else {
            break;
        }
    }
    let Some((first_pos, first_ch)) = text[..i].char_indices().next_back() else {
        return 0;
    };
    if first_ch == '\n' {
        return if skipped_space { i } else { first_pos };
    }
    let cls = classify_word_char(first_ch);
    i = first_pos;
    while i > 0 {
        let Some((pos, ch)) = text[..i].char_indices().next_back() else {
            break;
        };
        if ch != '\n' && classify_word_char(ch) == cls {
            i = pos;
        } else {
            break;
        }
    }
    i
}

pub(crate) fn next_word_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = clamp_char_boundary(text, byte_idx);
    if i >= text.len() {
        return text.len();
    }
    if text[i..].starts_with('\n') {
        return i + 1;
    }
    // Skip leading horizontal whitespace on the current line first.
    let mut skipped_space = false;
    while i < text.len() {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        if ch != '\n' && classify_word_char(ch) == WordClass::Whitespace {
            i += ch.len_utf8();
            skipped_space = true;
        } else {
            break;
        }
    }
    let Some(first_ch) = text[i..].chars().next() else {
        return text.len();
    };
    if first_ch == '\n' {
        return if skipped_space { i } else { i + 1 };
    }
    let cls = classify_word_char(first_ch);
    i += first_ch.len_utf8();
    while i < text.len() {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        if ch != '\n' && classify_word_char(ch) == cls {
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    i
}

fn byte_offset_for_display_col(line: &str, target_col: usize) -> usize {
    let mut used = 0usize;
    for (idx, ch) in line.char_indices() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > target_col {
            return idx;
        }
        used += cw;
    }
    line.len()
}
