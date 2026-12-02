use std::convert::Infallible;

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Rect, Size};

/// Pure in-memory Ratatui backend with zero OS console / `crossterm` dependencies.
/// Used by `cst-desktop`'s GPUI viewport element for same-frame rasterization and headless tests.
#[derive(Debug, Clone)]
pub struct MemoryBackend {
    buffer: Buffer,
    cursor: Position,
    cursor_visible: bool,
}

impl MemoryBackend {
    pub fn new(width: u16, height: u16) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        Self {
            buffer: Buffer::empty(Rect::new(0, 0, w, h)),
            cursor: Position::new(0, 0),
            cursor_visible: false,
        }
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        let w = width.max(1);
        let h = height.max(1);
        let target = Rect::new(0, 0, w, h);
        if self.buffer.area != target {
            self.buffer.resize(target);
        }
        self.cursor.x = self.cursor.x.min(w.saturating_sub(1));
        self.cursor.y = self.cursor.y.min(h.saturating_sub(1));
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn cursor_position(&self) -> Position {
        self.cursor
    }

    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }
}

impl Backend for MemoryBackend {
    type Error = Infallible;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let area = self.buffer.area;
        for (x, y, cell) in content {
            if x < area.width && y < area.height {
                self.buffer[(x, y)] = cell.clone();
            }
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.cursor_visible = false;
        Ok(())
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.cursor_visible = true;
        Ok(())
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        Ok(self.cursor)
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        let pos = position.into();
        let area = self.buffer.area;
        self.cursor = Position::new(
            pos.x.min(area.width.saturating_sub(1)),
            pos.y.min(area.height.saturating_sub(1)),
        );
        Ok(())
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.buffer.reset();
        Ok(())
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        let area = self.buffer.area;
        match clear_type {
            ClearType::All => self.buffer.reset(),
            ClearType::AfterCursor => {
                let start = self.buffer.index_of(self.cursor.x, self.cursor.y);
                for cell in &mut self.buffer.content[start..] {
                    cell.reset();
                }
            }
            ClearType::BeforeCursor => {
                let end = self.buffer.index_of(self.cursor.x, self.cursor.y) + 1;
                for cell in &mut self.buffer.content[..end] {
                    cell.reset();
                }
            }
            ClearType::CurrentLine => {
                for x in 0..area.width {
                    self.buffer[(x, self.cursor.y)].reset();
                }
            }
            ClearType::UntilNewLine => {
                for x in self.cursor.x..area.width {
                    self.buffer[(x, self.cursor.y)].reset();
                }
            }
        }
        Ok(())
    }

    fn size(&self) -> Result<Size, Self::Error> {
        Ok(Size::new(self.buffer.area.width, self.buffer.area.height))
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        Ok(WindowSize {
            columns_rows: Size::new(self.buffer.area.width, self.buffer.area.height),
            pixels: Size::new(0, 0),
        })
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}
