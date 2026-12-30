use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueOperation {
    Steer,
    Edit,
    Remove,
}

/// Clickable interactive target tracked per rendered frame for mouse hit-testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitAction {
    CopyText {
        key: String,
        text: String,
    },
    ToggleFold(String),
    ExportRunbook {
        entry_id: String,
        runbook_id: String,
    },
    OpenRunbook {
        entry_id: String,
        runbook_id: String,
    },
    FocusBitlockerInput {
        request_id: String,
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
        is_uncertain: bool,
    },
    OutboxRemove {
        session_id: Option<String>,
        client_message_id: String,
        is_uncertain: bool,
    },
    SelectQueueItem(String),
    SelectPopupItem(usize),
    TreeSelectRow(usize),
    TreeToggleFold(String),
    TreeSelectFilter(u8),
    TreeSelectModalOption(usize),
    ScrollToBottom,
    FocusEditor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitRegion {
    pub rect: Rect,
    pub action: HitAction,
}

impl HitRegion {
    pub fn new(rect: Rect, action: HitAction) -> Self {
        Self { rect, action }
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.rect.x
            && col < self.rect.x.saturating_add(self.rect.width)
            && row >= self.rect.y
            && row < self.rect.y.saturating_add(self.rect.height)
    }
}

/// Cell-based drag selection across the viewport buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSelection {
    pub anchor: Position,
    pub focus: Position,
    pub dragging: bool,
}

impl CellSelection {
    pub fn start(pos: Position) -> Self {
        Self {
            anchor: pos,
            focus: pos,
            dragging: true,
        }
    }

    pub fn update(&mut self, pos: Position) {
        self.focus = pos;
    }

    pub fn finish(&mut self) {
        self.dragging = false;
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    pub fn ordered(&self) -> (Position, Position) {
        if (self.anchor.y, self.anchor.x) <= (self.focus.y, self.focus.x) {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        if self.is_empty() {
            return false;
        }
        let (start, end) = self.ordered();
        if row < start.y || row > end.y {
            return false;
        }
        if start.y == end.y {
            return col >= start.x && col <= end.x;
        }
        if row == start.y {
            col >= start.x
        } else if row == end.y {
            col <= end.x
        } else {
            true
        }
    }

    /// Extracts plain UTF-8 text from the rendered buffer, trimming trailing right-edge padding.
    pub fn extract_text(&self, buffer: &Buffer) -> String {
        if self.is_empty() {
            return String::new();
        }
        let (start, end) = self.ordered();
        let area = buffer.area;
        let max_y = end.y.min(area.height.saturating_sub(1));
        let mut lines = Vec::new();
        for y in start.y.min(max_y)..=max_y {
            let x0 = if y == start.y { start.x } else { 0 };
            let x1 = if y == end.y {
                end.x.min(area.width.saturating_sub(1))
            } else {
                area.width.saturating_sub(1)
            };
            let mut row_text = String::new();
            let mut x = x0;
            while x <= x1 {
                let sym = buffer[(x, y)].symbol();
                if !sym.is_empty() {
                    row_text.push_str(sym);
                    let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                    x = x.saturating_add(w);
                } else {
                    x = x.saturating_add(1);
                }
            }
            let trimmed = row_text.trim_end();
            let cleaned = strip_tui_chrome_prefixes(trimmed);
            lines.push(cleaned);
        }
        lines.join("\n")
    }
}

/// Removes non-text TUI chrome icons (Nerd Font PUA / Braille spinner) without trimming whitespace,
/// used for mapped `CopySlice` text where trailing spaces before a soft-wrap continuation are significant.
pub fn strip_tui_chrome_glyphs_verbatim(line: &str) -> String {
    line.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{E000}'..='\u{F8FF}'
                    | '\u{F0000}'..='\u{F0FFF}'
                    | '⠋'..='⠏'
            )
        })
        .collect()
}

/// Removes non-text TUI chrome icons (Nerd Font PUA / Braille spinner / tree connectors)
/// when copying rendered lines (`10.tui.md` §2.3 & §5.3).
pub fn strip_tui_chrome_prefixes(line: &str) -> String {
    let had_leading_chrome = line
        .trim_start_matches(' ')
        .chars()
        .next()
        .is_some_and(|c| {
            matches!(
                c,
                '\u{E000}'..='\u{F8FF}'
                    | '\u{F0000}'..='\u{F0FFF}'
                    | '⠋'..='⠏'
            )
        });
    let mut s = strip_tui_chrome_glyphs_verbatim(line);
    let trimmed_end = s.trim_end();
    let trimmed_both = trimmed_end.trim_start_matches(' ');
    let is_table_line = (trimmed_both.starts_with('│') && trimmed_both.ends_with('│'))
        || (trimmed_both.starts_with(['┌', '├', '└']) && trimmed_both.ends_with(['┐', '┤', '┘']));
    if is_table_line {
        return trimmed_both.to_owned();
    }
    if had_leading_chrome {
        s = trimmed_both.to_owned();
    } else if let Some(rest) = trimmed_both
        .strip_prefix("├ ")
        .or_else(|| trimmed_both.strip_prefix("│ "))
        .or_else(|| trimmed_both.strip_prefix("└ "))
        .or_else(|| trimmed_both.strip_prefix("▌ "))
    {
        s = rest.to_owned();
    }
    s.trim_end().to_owned()
}
