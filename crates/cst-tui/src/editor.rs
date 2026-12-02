use cst_client::{ComposerDraft, InlineToken};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use zeroize::{Zeroize, Zeroizing};

/// Exact byte capacity for an 8×6 hyphenated BitLocker recovery password (`48 + 7 = 55`).
pub const MAX_BITLOCKER_PASSWORD_BYTES: usize = 55;
const HYPHEN_SLOTS: [usize; 7] = [6, 13, 20, 27, 34, 41, 48];

fn is_hyphen_slot(idx: usize) -> bool {
    HYPHEN_SLOTS.contains(&idx)
}

/// Fixed-capacity byte-by-byte zeroizing recovery password input for TUI BitLocker cards.
/// Raw bytes never enter Ratatui `Buffer`, logs, `ComposerDraft`, or undo history.
#[derive(Clone)]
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
            if self.len > 0 && !self.is_hyphen[self.len - 1] {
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
        if !trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            self.error_message =
                Some("粘贴内容含非法字符，恢复密码仅包含数字与连字符。".to_owned());
            return false;
        }
        if trimmed.len() == 48 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            self.zeroize_all();
            for b in trimmed.bytes() {
                if is_hyphen_slot(self.len) {
                    self.buf[self.len] = b'-';
                    self.is_hyphen[self.len] = true;
                    self.len += 1;
                }
                self.buf[self.len] = b;
                self.is_hyphen[self.len] = false;
                self.len += 1;
            }
            self.error_message = None;
            return true;
        }
        if trimmed.len() > MAX_BITLOCKER_PASSWORD_BYTES {
            self.error_message =
                Some("粘贴长度超出 55 字符上限，请核对八组六位数字恢复密码。".to_owned());
            return false;
        }
        self.zeroize_all();
        if trimmed.bytes().all(|b| b.is_ascii_digit()) {
            for b in trimmed.bytes() {
                if !self.push_ascii_byte(b) {
                    break;
                }
            }
            self.error_message = None;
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedEditorLine {
    pub text: String,
    /// Visual start/end column range of preedit text inside this line, if any.
    pub preedit_cols: Option<(usize, usize)>,
}

/// Pure Rust multi-line UTF-8 editor with IME preedit support and bidirectional `ComposerDraft` sync.
#[derive(Debug, Clone, Default)]
pub struct TuiEditor {
    text: String,
    /// Caret position as a UTF-8 byte offset within `text` (always on a char/grapheme boundary).
    cursor_byte: usize,
    preedit: Option<ImePreedit>,
    skill_token: Option<InlineToken>,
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

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.preedit.is_none() && self.skill_token.is_none()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor_byte = 0;
        self.preedit = None;
        self.skill_token = None;
    }

    pub fn set_text_and_cursor_char(&mut self, text: String, cursor_char: usize) {
        self.text = text;
        self.cursor_byte = char_offset_to_byte(&self.text, cursor_char);
        self.preedit = None;
    }

    pub fn sync_from_draft(&mut self, draft: &ComposerDraft, edit_rev: u64) {
        self.text = draft.text.clone();
        self.cursor_byte = char_offset_to_byte(&self.text, draft.cursor_char_offset);
        self.preedit = None;
        self.skill_token = draft
            .tokens
            .iter()
            .find(|t| matches!(t, InlineToken::Command { .. }))
            .cloned();
        self.last_synced_edit_rev = edit_rev;
    }

    pub fn write_to_draft(&self, draft: &mut ComposerDraft) {
        draft.text = self.text.clone();
        draft.cursor_char_offset = self.cursor_char_offset();
        draft
            .tokens
            .retain(|t| !matches!(t, InlineToken::Command { .. }));
        if let Some(tok) = &self.skill_token {
            draft.tokens.insert(0, tok.clone());
        }
    }

    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let clean = s.replace("\r\n", "\n").replace('\r', "\n");
        self.preedit = None;
        self.text.insert_str(self.cursor_byte, &clean);
        self.cursor_byte += clean.len();
    }

    pub fn set_preedit(&mut self, text: String, cursor_byte: usize) {
        if text.is_empty() {
            self.preedit = None;
        } else {
            let clamped = clamp_char_boundary(&text, cursor_byte);
            self.preedit = Some(ImePreedit {
                text,
                cursor_byte: clamped,
            });
        }
    }

    pub fn commit_preedit(&mut self, committed: &str) {
        self.preedit = None;
        self.insert_str(committed);
    }

    pub fn cancel_preedit(&mut self) -> bool {
        self.preedit.take().is_some()
    }

    pub fn replace_utf16_range(&mut self, range: std::ops::Range<usize>, replacement: &str) {
        let start = utf16_offset_to_byte(&self.text, range.start);
        let end = utf16_offset_to_byte(&self.text, range.end).max(start);
        let clean = replacement.replace("\r\n", "\n").replace('\r', "\n");
        self.text.replace_range(start..end, &clean);
        self.cursor_byte = start + clean.len();
        self.preedit = None;
    }

    pub fn replace_byte_range(&mut self, start: usize, end: usize, replacement: &str) {
        let s = clamp_char_boundary(&self.text, start);
        let e = clamp_char_boundary(&self.text, end).max(s);
        self.text.replace_range(s..e, replacement);
        self.cursor_byte = s + replacement.len();
        self.preedit = None;
    }

    pub fn backspace(&mut self) -> bool {
        self.preedit = None;
        if self.cursor_byte == 0 {
            if self.skill_token.take().is_some() {
                return true;
            }
            return false;
        }
        let prev = prev_grapheme_boundary(&self.text, self.cursor_byte);
        self.text.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        self.preedit = None;
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        let next = next_grapheme_boundary(&self.text, self.cursor_byte);
        self.text.drain(self.cursor_byte..next);
        true
    }

    pub fn move_left(&mut self) {
        self.cursor_byte = prev_grapheme_boundary(&self.text, self.cursor_byte);
    }

    pub fn move_right(&mut self) {
        self.cursor_byte = next_grapheme_boundary(&self.text, self.cursor_byte);
    }

    pub fn move_home(&mut self) {
        let line_start = self.text[..self.cursor_byte]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        self.cursor_byte = line_start;
    }

    pub fn move_end(&mut self) {
        let line_end = self.text[self.cursor_byte..]
            .find('\n')
            .map(|rel| self.cursor_byte + rel)
            .unwrap_or(self.text.len());
        self.cursor_byte = line_end;
    }

    pub fn move_up(&mut self) -> bool {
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
        let limit = max_width.max(4);
        let preedit_str = self.preedit.as_ref().map(|p| p.text.as_str()).unwrap_or("");
        let preedit_caret = self.preedit.as_ref().map(|p| p.cursor_byte).unwrap_or(0);

        let before = &self.text[..self.cursor_byte];
        let after = &self.text[self.cursor_byte..];
        let pre_before = &preedit_str[..preedit_caret.min(preedit_str.len())];
        let pre_after = &preedit_str[preedit_caret.min(preedit_str.len())..];

        let mut lines: Vec<WrappedEditorLine> = Vec::new();
        let mut cur = String::new();
        let mut cur_w = 0usize;
        let mut preedit_start_col: Option<usize> = None;
        let mut preedit_end_col: Option<usize> = None;

        let flush = |lines: &mut Vec<WrappedEditorLine>,
                     cur: &mut String,
                     cur_w: &mut usize,
                     ps: &mut Option<usize>,
                     pe: &mut Option<usize>| {
            let preedit_cols = match (*ps, *pe) {
                (Some(s), Some(e)) if e > s => Some((s, e)),
                _ => None,
            };
            lines.push(WrappedEditorLine {
                text: std::mem::take(cur),
                preedit_cols,
            });
            *cur_w = 0;
            *ps = None;
            *pe = None;
        };

        let push_segment = |seg: &str,
                            is_preedit: bool,
                            lines: &mut Vec<WrappedEditorLine>,
                            cur: &mut String,
                            cur_w: &mut usize,
                            ps: &mut Option<usize>,
                            pe: &mut Option<usize>| {
            for ch in seg.chars() {
                if ch == '\n' {
                    flush(lines, cur, cur_w, ps, pe);
                    continue;
                }
                let cw = ch.width().unwrap_or(0);
                if cw > 0 && *cur_w + cw > limit && *cur_w > 0 {
                    flush(lines, cur, cur_w, ps, pe);
                }
                if is_preedit && ps.is_none() {
                    *ps = Some(*cur_w);
                }
                cur.push(ch);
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
            &mut preedit_start_col,
            &mut preedit_end_col,
        );
        push_segment(
            pre_before,
            true,
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );
        let caret_pos = (cur_w.min(limit.saturating_sub(1)), lines.len());
        push_segment(
            pre_after,
            true,
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );
        push_segment(
            after,
            false,
            &mut lines,
            &mut cur,
            &mut cur_w,
            &mut preedit_start_col,
            &mut preedit_end_col,
        );

        flush(
            &mut lines,
            &mut cur,
            &mut cur_w,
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
