use std::collections::{HashMap, VecDeque};

use cst_tui::Rgb;
use gpui::{Pixels, ShapedLine, SharedString, TextRun, Window};

const MAX_RUNS: usize = 2048;
const MAX_CACHED_RUN_BYTES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShapeEnvironment {
    pub(super) mono: SharedString,
    pub(super) cjk: SharedString,
    pub(super) generation: usize,
    pub(super) scale_bits: u32,
    pub(super) size_bits: u32,
    pub(super) cell_width_bits: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct RowRunKey {
    pub(super) text: SharedString,
    pub(super) foreground: Rgb,
    pub(super) modifiers: u16,
    pub(super) columns: u16,
    pub(super) wide: bool,
    pub(super) monospaced: bool,
    pub(super) font_size_bits: u32,
}

#[derive(Default)]
pub(super) struct ViewportShapeCache {
    environment: Option<ShapeEnvironment>,
    runs: HashMap<RowRunKey, ShapedLine>,
    order: VecDeque<RowRunKey>,
}

impl ViewportShapeCache {
    pub(super) fn update_environment(&mut self, environment: ShapeEnvironment) {
        if self.environment.as_ref() != Some(&environment) {
            self.environment = Some(environment);
            self.runs.clear();
            self.order.clear();
        }
    }

    pub(super) fn shape(
        &mut self,
        key: RowRunKey,
        font_size: Pixels,
        cell_width: Pixels,
        run: TextRun,
        window: &Window,
    ) -> ShapedLine {
        if let Some(line) = self.runs.get(&key) {
            return line.clone();
        }
        let line = window.text_system().shape_line(
            key.text.clone(),
            font_size,
            &[run],
            key.monospaced.then_some(cell_width),
        );
        if key.text.len() <= MAX_CACHED_RUN_BYTES {
            if self.order.len() == MAX_RUNS
                && let Some(oldest) = self.order.pop_front()
            {
                self.runs.remove(&oldest);
            }
            self.order.push_back(key.clone());
            self.runs.insert(key, line.clone());
        }
        line
    }
}
