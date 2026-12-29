use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Widget};
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::branding::truncate_to_width_ellipsis;
use crate::engine::{OverlayBoxRect, RowRenderMeta, TuiKey};
use crate::selection::{HitAction, HitRegion};
use crate::theme::{Rgb, TuiPalette};

const BRAILLE_SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TuiTreeFilter {
    #[default]
    Default,
    NoTools,
    UserOnly,
    All,
}

impl TuiTreeFilter {
    pub const ALL: [Self; 4] = [Self::Default, Self::NoTools, Self::UserOnly, Self::All];

    pub fn index(self) -> u8 {
        match self {
            Self::Default => 0,
            Self::NoTools => 1,
            Self::UserOnly => 2,
            Self::All => 3,
        }
    }

    pub fn from_index(idx: u8) -> Self {
        match idx {
            1 => Self::NoTools,
            2 => Self::UserOnly,
            3 => Self::All,
            _ => Self::Default,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "默认",
            Self::NoTools => "无工具",
            Self::UserOnly => "仅用户",
            Self::All => "全部",
        }
    }

    pub fn next(self) -> Self {
        Self::from_index((self.index() + 1) % 4)
    }

    pub fn prev(self) -> Self {
        Self::from_index((self.index() + 3) % 4)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeModalState {
    None,
    ConfirmNavigate {
        target_id: String,
        selected: usize,
    },
    CustomSummaryInput {
        target_id: String,
        instructions: String,
    },
    Navigating {
        target_id: String,
        summarize: bool,
        started_at: Instant,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeKeyOutcome {
    None,
    Close,
    Notify(String),
    Error(String),
    CopyText(String),
    Navigate {
        session_id: String,
        entry_id: String,
        summarize: bool,
        custom_instructions: Option<String>,
    },
    AbortNavigate {
        session_id: String,
    },
}

#[derive(Debug, Clone)]
struct RawEntry {
    id: String,
    parent_id: Option<String>,
    entry_type: String,
    label: Option<String>,
    raw: Value,
}

#[derive(Debug, Clone, Copy)]
struct GutterCol {
    level: usize,
    show: bool,
}

#[derive(Debug, Clone)]
struct TreeWalkFrame<T> {
    key: T,
    indent: usize,
    just_branched: bool,
    show_connector: bool,
    is_last: bool,
    gutters: Vec<GutterCol>,
    is_virtual_root_child: bool,
}

#[derive(Debug, Clone)]
struct FlatNode {
    entry_idx: usize,
    indent: usize,
    show_connector: bool,
    is_last: bool,
    gutters: Vec<GutterCol>,
    is_virtual_root_child: bool,
}

#[derive(Debug, Clone)]
struct ToolCallMeta {
    name: String,
    args: Value,
}

#[derive(Debug, Clone)]
pub struct TuiTreePanel {
    pub session_id: String,
    pub load_seq: u64,
    pub loading: bool,
    pub error: Option<String>,
    entries: Vec<RawEntry>,
    entry_idx_by_id: BTreeMap<String, usize>,
    tool_calls: BTreeMap<String, ToolCallMeta>,
    leaf_id: Option<String>,
    flat_nodes: Vec<FlatNode>,
    filtered_nodes: Vec<FlatNode>,
    visible_parent: BTreeMap<String, Option<String>>,
    visible_children: BTreeMap<Option<String>, Vec<String>>,
    hidden_counts: BTreeMap<String, usize>,
    multiple_roots: bool,
    pub filter: TuiTreeFilter,
    pub search_query: String,
    folded_ids: BTreeSet<String>,
    pub selected_index: usize,
    last_selected_id: Option<String>,
    pub modal: TreeModalState,
    last_visible_rows: usize,
}

impl TuiTreePanel {
    pub fn new_loading(session_id: String) -> Self {
        Self::new_loading_with_seq(session_id, 0)
    }

    pub fn new_loading_with_seq(session_id: String, load_seq: u64) -> Self {
        Self {
            session_id,
            load_seq,
            loading: true,
            error: None,
            entries: Vec::new(),
            entry_idx_by_id: BTreeMap::new(),
            tool_calls: BTreeMap::new(),
            leaf_id: None,
            flat_nodes: Vec::new(),
            filtered_nodes: Vec::new(),
            visible_parent: BTreeMap::new(),
            visible_children: BTreeMap::new(),
            hidden_counts: BTreeMap::new(),
            multiple_roots: false,
            filter: TuiTreeFilter::Default,
            search_query: String::new(),
            folded_ids: BTreeSet::new(),
            selected_index: 0,
            last_selected_id: None,
            modal: TreeModalState::None,
            last_visible_rows: 8,
        }
    }

    pub fn apply_payload(&mut self, payload: &Value) {
        if let Some(id) = self.selected_entry_id() {
            self.last_selected_id = Some(id.to_owned());
        }
        self.loading = false;
        self.error = None;
        self.entries.clear();
        self.entry_idx_by_id.clear();
        self.tool_calls.clear();
        self.flat_nodes.clear();
        self.filtered_nodes.clear();
        self.visible_parent.clear();
        self.visible_children.clear();
        self.hidden_counts.clear();
        self.selected_index = 0;
        self.leaf_id = payload
            .get("leafId")
            .and_then(Value::as_str)
            .map(str::to_owned);

        if let Some(arr) = payload.get("entries").and_then(Value::as_array) {
            for item in arr {
                let (entry_val, label) = if let Some(inner) = item.get("entry") {
                    (
                        inner,
                        item.get("label").and_then(Value::as_str).map(str::to_owned),
                    )
                } else {
                    (
                        item,
                        item.get("label").and_then(Value::as_str).map(str::to_owned),
                    )
                };
                self.push_raw_entry(entry_val, label);
            }
        } else if let Some(tree_arr) = payload.get("tree").and_then(Value::as_array) {
            let mut stack: Vec<&Value> = tree_arr.iter().rev().collect();
            while let Some(node) = stack.pop() {
                if let Some(entry_val) = node.get("entry") {
                    let label = node.get("label").and_then(Value::as_str).map(str::to_owned);
                    self.push_raw_entry(entry_val, label);
                }
                if let Some(children) = node.get("children").and_then(Value::as_array) {
                    for child in children.iter().rev() {
                        stack.push(child);
                    }
                }
            }
        }

        self.rebuild_flat_tree();
        self.apply_filter();

        let target = self
            .last_selected_id
            .clone()
            .or_else(|| self.leaf_id.clone());
        if let Some(ref tid) = target {
            self.selected_index = self.find_nearest_visible_index(tid);
        } else {
            self.selected_index = self.filtered_nodes.len().saturating_sub(1);
        }
        self.last_selected_id = self.selected_entry_id().map(str::to_owned);
    }

    pub fn set_error(&mut self, msg: String) {
        self.loading = false;
        self.error = Some(msg);
        if matches!(self.modal, TreeModalState::Navigating { .. }) {
            self.modal = TreeModalState::None;
        }
    }

    pub fn is_navigating(&self) -> bool {
        matches!(self.modal, TreeModalState::Navigating { .. })
    }

    pub fn has_modal(&self) -> bool {
        !matches!(self.modal, TreeModalState::None)
    }

    pub fn active_text_input(&self) -> Option<&str> {
        match &self.modal {
            TreeModalState::None => Some(&self.search_query),
            TreeModalState::CustomSummaryInput { instructions, .. } => Some(instructions),
            TreeModalState::ConfirmNavigate { .. } | TreeModalState::Navigating { .. } => None,
        }
    }

    pub fn apply_text_input(&mut self, text: String) {
        match &mut self.modal {
            TreeModalState::None => {
                if self.search_query != text {
                    self.search_query = text;
                    self.folded_ids.clear();
                    self.apply_filter();
                }
            }
            TreeModalState::CustomSummaryInput { instructions, .. } => {
                *instructions = text;
            }
            TreeModalState::ConfirmNavigate { .. } | TreeModalState::Navigating { .. } => {}
        }
    }

    pub fn selected_entry_id(&self) -> Option<&str> {
        let node = self.filtered_nodes.get(self.selected_index)?;
        self.entries.get(node.entry_idx).map(|e| e.id.as_str())
    }

    pub fn visible_count(&self) -> usize {
        self.filtered_nodes.len()
    }

    pub fn scroll_by(&mut self, delta: isize) {
        if self.filtered_nodes.is_empty() || self.has_modal() {
            return;
        }
        let max_idx = self.filtered_nodes.len().saturating_sub(1);
        let next = if delta < 0 {
            self.selected_index.saturating_sub(delta.unsigned_abs())
        } else {
            self.selected_index
                .saturating_add(delta as usize)
                .min(max_idx)
        };
        self.selected_index = next;
        self.last_selected_id = self.selected_entry_id().map(str::to_owned);
    }

    pub fn select_filter(&mut self, filter: TuiTreeFilter) {
        if self.has_modal() {
            return;
        }
        self.filter = filter;
        self.folded_ids.clear();
        self.apply_filter();
    }

    pub fn toggle_fold_by_id(&mut self, entry_id: &str) {
        if self.has_modal() {
            return;
        }
        if self.folded_ids.contains(entry_id) {
            self.folded_ids.remove(entry_id);
            self.apply_filter();
        } else if self.is_foldable(entry_id) {
            self.folded_ids.insert(entry_id.to_owned());
            self.apply_filter();
        }
    }

    pub fn select_row_click(&mut self, idx: usize) -> TreeKeyOutcome {
        if self.has_modal() || idx >= self.filtered_nodes.len() {
            return TreeKeyOutcome::None;
        }
        if self.selected_index == idx {
            return self.activate_selected_node();
        }
        self.selected_index = idx;
        self.last_selected_id = self.selected_entry_id().map(str::to_owned);
        TreeKeyOutcome::None
    }

    pub fn select_modal_option_click(&mut self, opt: usize) -> TreeKeyOutcome {
        if let TreeModalState::ConfirmNavigate { target_id, .. } = &self.modal {
            let target_id = target_id.clone();
            return self.confirm_modal_choice(target_id, opt);
        }
        TreeKeyOutcome::None
    }

    pub fn hover_modal_option(&mut self, opt: usize) -> bool {
        if let TreeModalState::ConfirmNavigate { selected, .. } = &mut self.modal
            && opt < 3
            && *selected != opt
        {
            *selected = opt;
            return true;
        }
        false
    }

    pub fn dismiss_modal(&mut self) -> bool {
        match &self.modal {
            TreeModalState::ConfirmNavigate { .. } => {
                self.modal = TreeModalState::None;
                true
            }
            TreeModalState::CustomSummaryInput { target_id, .. } => {
                let target_id = target_id.clone();
                self.modal = TreeModalState::ConfirmNavigate {
                    target_id,
                    selected: 2,
                };
                true
            }
            TreeModalState::None | TreeModalState::Navigating { .. } => false,
        }
    }

    pub fn handle_key(&mut self, key: TuiKey) -> TreeKeyOutcome {
        match &mut self.modal {
            TreeModalState::Navigating { .. } => {
                if matches!(key, TuiKey::Escape) {
                    self.modal = TreeModalState::None;
                    return TreeKeyOutcome::AbortNavigate {
                        session_id: self.session_id.clone(),
                    };
                }
                return TreeKeyOutcome::None;
            }
            TreeModalState::ConfirmNavigate {
                target_id,
                selected,
            } => {
                let target = target_id.clone();
                match key {
                    TuiKey::Up => {
                        *selected = if *selected == 0 { 2 } else { *selected - 1 };
                        return TreeKeyOutcome::None;
                    }
                    TuiKey::Down => {
                        *selected = (*selected + 1) % 3;
                        return TreeKeyOutcome::None;
                    }
                    TuiKey::Enter => {
                        let choice = *selected;
                        return self.confirm_modal_choice(target, choice);
                    }
                    TuiKey::Escape => {
                        self.modal = TreeModalState::None;
                        return TreeKeyOutcome::None;
                    }
                    _ => return TreeKeyOutcome::None,
                }
            }
            TreeModalState::CustomSummaryInput {
                target_id,
                instructions,
            } => {
                let target = target_id.clone();
                match key {
                    TuiKey::Enter => {
                        let inst = instructions.trim().to_owned();
                        self.modal = TreeModalState::Navigating {
                            target_id: target.clone(),
                            summarize: true,
                            started_at: Instant::now(),
                        };
                        return TreeKeyOutcome::Navigate {
                            session_id: self.session_id.clone(),
                            entry_id: target,
                            summarize: true,
                            custom_instructions: (!inst.is_empty()).then_some(inst),
                        };
                    }
                    TuiKey::Escape => {
                        self.modal = TreeModalState::ConfirmNavigate {
                            target_id: target,
                            selected: 2,
                        };
                        return TreeKeyOutcome::None;
                    }
                    TuiKey::Backspace => {
                        instructions.pop();
                        return TreeKeyOutcome::None;
                    }
                    TuiKey::CtrlBackspace | TuiKey::CtrlW => {
                        let cut =
                            crate::editor::prev_word_boundary(instructions, instructions.len());
                        instructions.truncate(cut);
                        return TreeKeyOutcome::None;
                    }
                    TuiKey::CtrlU => {
                        instructions.clear();
                        return TreeKeyOutcome::None;
                    }
                    TuiKey::Char(ch) if !ch.is_control() => {
                        instructions.push(ch);
                        return TreeKeyOutcome::None;
                    }
                    _ => return TreeKeyOutcome::None,
                }
            }
            TreeModalState::None => {}
        }

        let page_step = self.last_visible_rows.max(5);
        match key {
            TuiKey::Up => {
                if !self.filtered_nodes.is_empty() {
                    self.selected_index = if self.selected_index == 0 {
                        self.filtered_nodes.len() - 1
                    } else {
                        self.selected_index - 1
                    };
                    self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                }
                TreeKeyOutcome::None
            }
            TuiKey::Down => {
                if !self.filtered_nodes.is_empty() {
                    self.selected_index = (self.selected_index + 1) % self.filtered_nodes.len();
                    self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                }
                TreeKeyOutcome::None
            }
            TuiKey::Left | TuiKey::PageUp => {
                if !self.filtered_nodes.is_empty() {
                    self.selected_index = self.selected_index.saturating_sub(page_step);
                    self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                }
                TreeKeyOutcome::None
            }
            TuiKey::Right | TuiKey::PageDown => {
                if !self.filtered_nodes.is_empty() {
                    self.selected_index = (self.selected_index + page_step)
                        .min(self.filtered_nodes.len().saturating_sub(1));
                    self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                }
                TreeKeyOutcome::None
            }
            TuiKey::Home | TuiKey::CtrlHome => {
                if !self.filtered_nodes.is_empty() {
                    self.selected_index = 0;
                    self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                }
                TreeKeyOutcome::None
            }
            TuiKey::End | TuiKey::CtrlEnd => {
                if !self.filtered_nodes.is_empty() {
                    self.selected_index = self.filtered_nodes.len() - 1;
                    self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                }
                TreeKeyOutcome::None
            }
            TuiKey::CtrlLeft => {
                if let Some(id) = self.selected_entry_id().map(str::to_owned) {
                    if self.is_foldable(&id) && !self.folded_ids.contains(&id) {
                        self.folded_ids.insert(id);
                        self.apply_filter();
                    } else {
                        self.selected_index = self.find_branch_segment_start(false);
                        self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                    }
                }
                TreeKeyOutcome::None
            }
            TuiKey::CtrlRight => {
                if let Some(id) = self.selected_entry_id().map(str::to_owned) {
                    if self.folded_ids.remove(&id) {
                        self.apply_filter();
                    } else {
                        self.selected_index = self.find_branch_segment_start(true);
                        self.last_selected_id = self.selected_entry_id().map(str::to_owned);
                    }
                }
                TreeKeyOutcome::None
            }
            TuiKey::Tab => {
                self.filter = self.filter.next();
                self.folded_ids.clear();
                self.apply_filter();
                TreeKeyOutcome::None
            }
            TuiKey::ShiftTab => {
                self.filter = self.filter.prev();
                self.folded_ids.clear();
                self.apply_filter();
                TreeKeyOutcome::None
            }
            TuiKey::Enter => self.activate_selected_node(),
            TuiKey::CtrlC | TuiKey::CtrlShiftC => {
                if let Some(text) = self.selected_copy_text() {
                    TreeKeyOutcome::CopyText(text)
                } else {
                    TreeKeyOutcome::Error("当前节点没有可复制的正文".to_owned())
                }
            }
            TuiKey::Escape => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.folded_ids.clear();
                    self.apply_filter();
                    TreeKeyOutcome::None
                } else {
                    TreeKeyOutcome::Close
                }
            }
            TuiKey::Backspace => {
                if !self.search_query.is_empty() {
                    self.search_query.pop();
                    self.folded_ids.clear();
                    self.apply_filter();
                }
                TreeKeyOutcome::None
            }
            TuiKey::CtrlBackspace | TuiKey::CtrlW => {
                if !self.search_query.is_empty() {
                    let cut = crate::editor::prev_word_boundary(
                        &self.search_query,
                        self.search_query.len(),
                    );
                    self.search_query.truncate(cut);
                    self.folded_ids.clear();
                    self.apply_filter();
                }
                TreeKeyOutcome::None
            }
            TuiKey::CtrlU => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.folded_ids.clear();
                    self.apply_filter();
                }
                TreeKeyOutcome::None
            }
            TuiKey::Char(ch) if !ch.is_control() => {
                self.search_query.push(ch);
                self.folded_ids.clear();
                self.apply_filter();
                TreeKeyOutcome::None
            }
            _ => TreeKeyOutcome::None,
        }
    }

    fn activate_selected_node(&mut self) -> TreeKeyOutcome {
        let Some(target_id) = self.selected_entry_id().map(str::to_owned) else {
            return TreeKeyOutcome::None;
        };
        if self.leaf_id.as_deref() == Some(target_id.as_str()) {
            return TreeKeyOutcome::Notify("当前已位于该分支节点".to_owned());
        }
        self.modal = TreeModalState::ConfirmNavigate {
            target_id,
            selected: 0,
        };
        TreeKeyOutcome::None
    }

    fn confirm_modal_choice(&mut self, target_id: String, choice: usize) -> TreeKeyOutcome {
        match choice {
            0 => {
                self.modal = TreeModalState::Navigating {
                    target_id: target_id.clone(),
                    summarize: false,
                    started_at: Instant::now(),
                };
                TreeKeyOutcome::Navigate {
                    session_id: self.session_id.clone(),
                    entry_id: target_id,
                    summarize: false,
                    custom_instructions: None,
                }
            }
            1 => {
                self.modal = TreeModalState::Navigating {
                    target_id: target_id.clone(),
                    summarize: true,
                    started_at: Instant::now(),
                };
                TreeKeyOutcome::Navigate {
                    session_id: self.session_id.clone(),
                    entry_id: target_id,
                    summarize: true,
                    custom_instructions: None,
                }
            }
            2 => {
                self.modal = TreeModalState::CustomSummaryInput {
                    target_id,
                    instructions: String::new(),
                };
                TreeKeyOutcome::None
            }
            _ => TreeKeyOutcome::None,
        }
    }

    fn push_raw_entry(&mut self, entry_val: &Value, label: Option<String>) {
        let Some(id) = entry_val.get("id").and_then(Value::as_str) else {
            return;
        };
        if self.entry_idx_by_id.contains_key(id) {
            return;
        }
        let parent_id = entry_val
            .get("parentId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let entry_type = entry_val
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        if entry_type == "message"
            && entry_val.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
            && let Some(blocks) = entry_val
                .pointer("/message/content")
                .and_then(Value::as_array)
        {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("toolCall")
                    && let Some(tc_id) = block.get("id").and_then(Value::as_str)
                {
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_owned();
                    let args = block
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(Default::default()));
                    self.tool_calls
                        .insert(tc_id.to_owned(), ToolCallMeta { name, args });
                }
            }
        }

        let idx = self.entries.len();
        self.entry_idx_by_id.insert(id.to_owned(), idx);
        self.entries.push(RawEntry {
            id: id.to_owned(),
            parent_id,
            entry_type,
            label,
            raw: entry_val.clone(),
        });
    }

    fn rebuild_flat_tree(&mut self) {
        self.flat_nodes.clear();
        if self.entries.is_empty() {
            return;
        }
        let mut children_map: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            let parent_idx = entry
                .parent_id
                .as_deref()
                .and_then(|pid| self.entry_idx_by_id.get(pid).copied());
            children_map.entry(parent_idx).or_default().push(idx);
        }
        let roots = children_map.get(&None).cloned().unwrap_or_default();
        if roots.is_empty() {
            return;
        }

        // Iterative post-order to mark subtrees containing active leaf
        let mut preorder = Vec::with_capacity(self.entries.len());
        let mut pstack: Vec<usize> = roots.iter().rev().copied().collect();
        while let Some(u) = pstack.pop() {
            preorder.push(u);
            if let Some(ch) = children_map.get(&Some(u)) {
                for &c in ch.iter().rev() {
                    pstack.push(c);
                }
            }
        }
        let mut contains_active = vec![false; self.entries.len()];
        for &u in preorder.iter().rev() {
            let mut has = self.leaf_id.as_deref() == Some(self.entries[u].id.as_str());
            if let Some(ch) = children_map.get(&Some(u)) {
                for &c in ch {
                    if contains_active[c] {
                        has = true;
                    }
                }
            }
            contains_active[u] = has;
        }

        let multiple_roots = roots.len() > 1;
        self.multiple_roots = multiple_roots;
        let mut ordered_roots = roots;
        ordered_roots.sort_by_key(|&idx| usize::from(!contains_active[idx]));

        let mut stack: Vec<TreeWalkFrame<usize>> = Vec::new();
        for (i, &r) in ordered_roots.iter().enumerate().rev() {
            let is_last = i + 1 == ordered_roots.len();
            stack.push(TreeWalkFrame {
                key: r,
                indent: usize::from(multiple_roots),
                just_branched: multiple_roots,
                show_connector: multiple_roots,
                is_last,
                gutters: Vec::new(),
                is_virtual_root_child: multiple_roots,
            });
        }

        while let Some(TreeWalkFrame {
            key: idx,
            indent,
            just_branched,
            show_connector,
            is_last,
            gutters,
            is_virtual_root_child,
        }) = stack.pop()
        {
            self.flat_nodes.push(FlatNode {
                entry_idx: idx,
                indent,
                show_connector,
                is_last,
                gutters: gutters.clone(),
                is_virtual_root_child,
            });
            let children = children_map.get(&Some(idx)).cloned().unwrap_or_default();
            let multiple_children = children.len() > 1;
            let mut ordered_children = Vec::with_capacity(children.len());
            for &c in &children {
                if contains_active[c] {
                    ordered_children.push(c);
                }
            }
            for &c in &children {
                if !contains_active[c] {
                    ordered_children.push(c);
                }
            }
            let child_indent = if multiple_children || (just_branched && indent > 0) {
                indent + 1
            } else {
                indent
            };
            let connector_displayed = show_connector && !is_virtual_root_child;
            let current_display_indent = if multiple_roots {
                indent.saturating_sub(1)
            } else {
                indent
            };
            let connector_pos = current_display_indent.saturating_sub(1);
            let mut child_gutters = gutters;
            if connector_displayed {
                child_gutters.push(GutterCol {
                    level: connector_pos,
                    show: !is_last,
                });
            }
            for (i, &c) in ordered_children.iter().enumerate().rev() {
                let child_is_last = i + 1 == ordered_children.len();
                stack.push(TreeWalkFrame {
                    key: c,
                    indent: child_indent,
                    just_branched: multiple_children,
                    show_connector: multiple_children,
                    is_last: child_is_last,
                    gutters: child_gutters.clone(),
                    is_virtual_root_child: false,
                });
            }
        }
    }

    fn apply_filter(&mut self) {
        if !self.filtered_nodes.is_empty()
            && let Some(id) = self.selected_entry_id()
        {
            self.last_selected_id = Some(id.to_owned());
        }

        let tokens: Vec<String> = self
            .search_query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();

        let pre_fold: Vec<FlatNode> = self
            .flat_nodes
            .iter()
            .filter(|node| self.entry_passes_filter(&self.entries[node.entry_idx], &tokens))
            .cloned()
            .collect();

        self.hidden_counts.clear();
        if self.folded_ids.is_empty() {
            self.filtered_nodes = pre_fold;
        } else {
            let mut folded_owner: BTreeMap<String, String> = BTreeMap::new();
            for node in &self.flat_nodes {
                let entry = &self.entries[node.entry_idx];
                if let Some(ref pid) = entry.parent_id {
                    if self.folded_ids.contains(pid) {
                        folded_owner.insert(entry.id.clone(), pid.clone());
                    } else if let Some(root_fold) = folded_owner.get(pid).cloned() {
                        folded_owner.insert(entry.id.clone(), root_fold);
                    }
                }
            }
            let mut visible = Vec::with_capacity(pre_fold.len());
            for node in pre_fold {
                let id = &self.entries[node.entry_idx].id;
                if let Some(owner) = folded_owner.get(id) {
                    *self.hidden_counts.entry(owner.clone()).or_insert(0) += 1;
                } else {
                    visible.push(node);
                }
            }
            self.filtered_nodes = visible;
        }

        self.recalculate_visual_structure();

        if let Some(ref last_id) = self.last_selected_id {
            self.selected_index = self.find_nearest_visible_index(last_id);
        } else if self.selected_index >= self.filtered_nodes.len() {
            self.selected_index = self.filtered_nodes.len().saturating_sub(1);
        }
        if !self.filtered_nodes.is_empty() {
            self.last_selected_id = self.selected_entry_id().map(str::to_owned);
        }
    }

    fn entry_passes_filter(&self, entry: &RawEntry, tokens: &[String]) -> bool {
        if entry.entry_type == "usage" {
            return false;
        }
        let is_current_leaf = self.leaf_id.as_deref() == Some(entry.id.as_str());
        let role = entry
            .raw
            .pointer("/message/role")
            .and_then(Value::as_str)
            .unwrap_or("");

        if entry.entry_type == "message" && role == "assistant" && !is_current_leaf {
            let has_text = has_text_content(entry.raw.pointer("/message/content"));
            let stop_reason = entry
                .raw
                .pointer("/message/stopReason")
                .and_then(Value::as_str);
            let steered = entry
                .raw
                .pointer("/message/steered")
                .and_then(Value::as_bool)
                == Some(true);
            let is_err_or_aborted =
                steered || stop_reason.is_some_and(|r| r != "stop" && r != "toolUse");
            if !has_text && !is_err_or_aborted {
                return false;
            }
        }

        let is_settings = matches!(
            entry.entry_type.as_str(),
            "label"
                | "context_edit"
                | "custom"
                | "model_change"
                | "thinking_level_change"
                | "session_info"
        ) || (entry.entry_type == "custom_message"
            && entry.raw.get("display").and_then(Value::as_bool) == Some(false));

        let passes = match self.filter {
            TuiTreeFilter::Default => !is_settings,
            TuiTreeFilter::NoTools => {
                !is_settings && !(entry.entry_type == "message" && role == "toolResult")
            }
            TuiTreeFilter::UserOnly => entry.entry_type == "message" && role == "user",
            TuiTreeFilter::All => true,
        };
        if !passes {
            return false;
        }
        if !tokens.is_empty() {
            let hay = self.searchable_text(entry).to_lowercase();
            return tokens.iter().all(|t| hay.contains(t));
        }
        true
    }

    fn recalculate_visual_structure(&mut self) {
        self.visible_parent.clear();
        self.visible_children.clear();
        if self.filtered_nodes.is_empty() {
            return;
        }

        let visible_ids: BTreeSet<String> = self
            .filtered_nodes
            .iter()
            .map(|n| self.entries[n.entry_idx].id.clone())
            .collect();

        let mut vis_parent: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut vis_children: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
        vis_children.insert(None, Vec::new());

        for node in &self.filtered_nodes {
            let id = self.entries[node.entry_idx].id.clone();
            let mut cur = self.entries[node.entry_idx].parent_id.clone();
            let mut ancestor = None;
            while let Some(pid) = cur {
                if visible_ids.contains(&pid) {
                    ancestor = Some(pid);
                    break;
                }
                cur = self
                    .entry_idx_by_id
                    .get(&pid)
                    .and_then(|&i| self.entries[i].parent_id.clone());
            }
            vis_parent.insert(id.clone(), ancestor.clone());
            vis_children.entry(ancestor).or_default().push(id);
        }

        let visible_roots = vis_children.get(&None).cloned().unwrap_or_default();
        self.multiple_roots = visible_roots.len() > 1;

        let mut pos_by_id: BTreeMap<String, usize> = BTreeMap::new();
        for (i, n) in self.filtered_nodes.iter().enumerate() {
            pos_by_id.insert(self.entries[n.entry_idx].id.clone(), i);
        }

        let mut stack: Vec<TreeWalkFrame<String>> = Vec::new();
        for (i, r) in visible_roots.iter().enumerate().rev() {
            let is_last = i + 1 == visible_roots.len();
            stack.push(TreeWalkFrame {
                key: r.clone(),
                indent: usize::from(self.multiple_roots),
                just_branched: self.multiple_roots,
                show_connector: self.multiple_roots,
                is_last,
                gutters: Vec::new(),
                is_virtual_root_child: self.multiple_roots,
            });
        }

        while let Some(TreeWalkFrame {
            key: node_id,
            indent,
            just_branched,
            show_connector,
            is_last,
            gutters,
            is_virtual_root_child,
        }) = stack.pop()
        {
            if let Some(&pos) = pos_by_id.get(&node_id) {
                let fn_ref = &mut self.filtered_nodes[pos];
                fn_ref.indent = indent;
                fn_ref.show_connector = show_connector;
                fn_ref.is_last = is_last;
                fn_ref.gutters = gutters.clone();
                fn_ref.is_virtual_root_child = is_virtual_root_child;
            }
            let children = vis_children
                .get(&Some(node_id))
                .cloned()
                .unwrap_or_default();
            let multiple_children = children.len() > 1;
            let child_indent = if multiple_children || (just_branched && indent > 0) {
                indent + 1
            } else {
                indent
            };
            let connector_displayed = show_connector && !is_virtual_root_child;
            let current_display_indent = if self.multiple_roots {
                indent.saturating_sub(1)
            } else {
                indent
            };
            let connector_pos = current_display_indent.saturating_sub(1);
            let mut child_gutters = gutters;
            if connector_displayed {
                child_gutters.push(GutterCol {
                    level: connector_pos,
                    show: !is_last,
                });
            }
            for (i, c) in children.iter().enumerate().rev() {
                let child_is_last = i + 1 == children.len();
                stack.push(TreeWalkFrame {
                    key: c.clone(),
                    indent: child_indent,
                    just_branched: multiple_children,
                    show_connector: multiple_children,
                    is_last: child_is_last,
                    gutters: child_gutters.clone(),
                    is_virtual_root_child: false,
                });
            }
        }

        self.visible_parent = vis_parent;
        self.visible_children = vis_children;
    }

    fn find_nearest_visible_index(&self, entry_id: &str) -> usize {
        if self.filtered_nodes.is_empty() {
            return 0;
        }
        let mut visible_pos: BTreeMap<&str, usize> = BTreeMap::new();
        for (i, n) in self.filtered_nodes.iter().enumerate() {
            visible_pos.insert(self.entries[n.entry_idx].id.as_str(), i);
        }
        let mut cur = Some(entry_id);
        let mut guard = 0usize;
        while let Some(id) = cur {
            if let Some(&idx) = visible_pos.get(id) {
                return idx;
            }
            guard += 1;
            if guard > self.entries.len() + 1 {
                break;
            }
            cur = self
                .entry_idx_by_id
                .get(id)
                .and_then(|&i| self.entries[i].parent_id.as_deref());
        }
        self.filtered_nodes.len().saturating_sub(1)
    }

    fn is_foldable(&self, entry_id: &str) -> bool {
        let has_children = self
            .visible_children
            .get(&Some(entry_id.to_owned()))
            .is_some_and(|c| !c.is_empty());
        if !has_children && !self.folded_ids.contains(entry_id) {
            return false;
        }
        match self.visible_parent.get(entry_id) {
            Some(None) | None => true,
            Some(Some(pid)) => self
                .visible_children
                .get(&Some(pid.clone()))
                .is_some_and(|siblings| siblings.len() > 1),
        }
    }

    fn find_branch_segment_start(&self, down: bool) -> usize {
        let Some(selected_id) = self.selected_entry_id().map(str::to_owned) else {
            return self.selected_index;
        };
        let mut index_by_id: BTreeMap<&str, usize> = BTreeMap::new();
        for (i, n) in self.filtered_nodes.iter().enumerate() {
            index_by_id.insert(self.entries[n.entry_idx].id.as_str(), i);
        }
        let mut current = selected_id;
        if down {
            loop {
                let children = self
                    .visible_children
                    .get(&Some(current.clone()))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if children.is_empty() {
                    return *index_by_id
                        .get(current.as_str())
                        .unwrap_or(&self.selected_index);
                }
                if children.len() > 1 {
                    return *index_by_id
                        .get(children[0].as_str())
                        .unwrap_or(&self.selected_index);
                }
                current = children[0].clone();
            }
        } else {
            loop {
                let Some(Some(parent_id)) = self.visible_parent.get(&current) else {
                    return *index_by_id
                        .get(current.as_str())
                        .unwrap_or(&self.selected_index);
                };
                let siblings = self
                    .visible_children
                    .get(&Some(parent_id.clone()))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if siblings.len() > 1
                    && let Some(&seg_idx) = index_by_id.get(current.as_str())
                    && seg_idx < self.selected_index
                {
                    return seg_idx;
                }
                current = parent_id.clone();
            }
        }
    }

    fn searchable_text(&self, entry: &RawEntry) -> String {
        let mut parts = Vec::new();
        if let Some(ref lbl) = entry.label {
            parts.push(lbl.clone());
        }
        match entry.entry_type.as_str() {
            "message" => {
                let role = entry
                    .raw
                    .pointer("/message/role")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                parts.push(role.to_owned());
                let text = extract_text_content(entry.raw.pointer("/message/content"));
                if !text.is_empty() {
                    parts.push(text);
                }
                if role == "toolResult"
                    && let Some(tc_id) = entry
                        .raw
                        .pointer("/message/toolCallId")
                        .and_then(Value::as_str)
                    && let Some(tc) = self.tool_calls.get(tc_id)
                {
                    parts.push(format_tool_call(&tc.name, &tc.args));
                }
                if role == "bashExecution"
                    && let Some(cmd) = entry
                        .raw
                        .pointer("/message/command")
                        .and_then(Value::as_str)
                {
                    parts.push(cmd.to_owned());
                }
            }
            "custom_message" => {
                if let Some(ct) = entry.raw.get("customType").and_then(Value::as_str) {
                    parts.push(ct.to_owned());
                }
                parts.push(extract_text_content(entry.raw.get("content")));
            }
            "compaction" => parts.push("compaction 压缩".to_owned()),
            "branch_summary" => {
                parts.push("branch summary 分支摘要".to_owned());
                if let Some(s) = entry.raw.get("summary").and_then(Value::as_str) {
                    parts.push(s.to_owned());
                }
            }
            "model_change" => {
                parts.push("model".to_owned());
                if let Some(m) = entry.raw.get("modelId").and_then(Value::as_str) {
                    parts.push(m.to_owned());
                }
            }
            "thinking_level_change" => {
                parts.push("thinking".to_owned());
                if let Some(lv) = entry.raw.get("thinkingLevel").and_then(Value::as_str) {
                    parts.push(lv.to_owned());
                }
            }
            "session_info" => {
                parts.push("title".to_owned());
                if let Some(n) = entry.raw.get("name").and_then(Value::as_str) {
                    parts.push(n.to_owned());
                }
            }
            _ => {}
        }
        parts.join(" ")
    }

    fn selected_copy_text(&self) -> Option<String> {
        let node = self.filtered_nodes.get(self.selected_index)?;
        let entry = &self.entries[node.entry_idx];
        let text = match entry.entry_type.as_str() {
            "message" => {
                let role = entry
                    .raw
                    .pointer("/message/role")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if role == "bashExecution" {
                    entry
                        .raw
                        .pointer("/message/command")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned()
                } else {
                    let body = extract_text_content(entry.raw.pointer("/message/content"));
                    if !body.is_empty() {
                        body
                    } else {
                        entry
                            .raw
                            .pointer("/message/errorMessage")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned()
                    }
                }
            }
            "custom_message" => extract_text_content(entry.raw.get("content")),
            "compaction" | "branch_summary" => entry
                .raw
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            _ => String::new(),
        };
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    fn display_segments(&self, entry: &RawEntry, palette: TuiPalette) -> Vec<(String, Rgb, bool)> {
        let mut out = Vec::new();
        if let Some(ref lbl) = entry.label {
            out.push((format!("[{lbl}] "), palette.status_warning, true));
        }
        match entry.entry_type.as_str() {
            "message" => {
                let role = entry
                    .raw
                    .pointer("/message/role")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match role {
                    "user" => {
                        let content = normalize_inline(
                            &extract_text_content(entry.raw.pointer("/message/content")),
                            200,
                        );
                        out.push(("user: ".to_owned(), palette.accent_ink, false));
                        out.push((content, palette.text_primary, false));
                    }
                    "assistant" => {
                        let text = normalize_inline(
                            &extract_text_content(entry.raw.pointer("/message/content")),
                            200,
                        );
                        out.push(("assistant: ".to_owned(), palette.status_success, false));
                        if !text.is_empty() {
                            out.push((text, palette.text_primary, false));
                        } else if entry
                            .raw
                            .pointer("/message/stopReason")
                            .and_then(Value::as_str)
                            == Some("aborted")
                        {
                            out.push(("(已中止)".to_owned(), palette.text_muted, false));
                        } else if entry
                            .raw
                            .pointer("/message/steered")
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            out.push(("(已转向新指令)".to_owned(), palette.text_muted, false));
                        } else if let Some(err) = entry
                            .raw
                            .pointer("/message/errorMessage")
                            .and_then(Value::as_str)
                        {
                            out.push((normalize_inline(err, 80), palette.status_danger, false));
                        } else {
                            out.push(("(无正文)".to_owned(), palette.text_muted, false));
                        }
                    }
                    "toolResult" => {
                        let tool_text = entry
                            .raw
                            .pointer("/message/toolCallId")
                            .and_then(Value::as_str)
                            .and_then(|id| self.tool_calls.get(id))
                            .map(|tc| format_tool_call(&tc.name, &tc.args))
                            .unwrap_or_else(|| {
                                let name = entry
                                    .raw
                                    .pointer("/message/toolName")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool");
                                format!("[{name}]")
                            });
                        out.push((tool_text, palette.text_muted, false));
                    }
                    "bashExecution" => {
                        let cmd = normalize_inline(
                            entry
                                .raw
                                .pointer("/message/command")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                            80,
                        );
                        out.push((format!("[bash: {cmd}]"), palette.text_muted, false));
                    }
                    other => {
                        out.push((format!("[{other}]"), palette.text_muted, false));
                    }
                }
            }
            "custom_message" => {
                let ct = entry
                    .raw
                    .get("customType")
                    .and_then(Value::as_str)
                    .unwrap_or("custom");
                let tag = match ct {
                    "cst-env-snapshot" => "环境信息",
                    "cst-runbook-exec" => "命令执行",
                    _ => ct,
                };
                let text = normalize_inline(&extract_text_content(entry.raw.get("content")), 160);
                out.push((format!("[{tag}]: "), palette.accent_ink, false));
                out.push((text, palette.text_primary, false));
            }
            "compaction" => {
                let tokens = entry
                    .raw
                    .get("tokensBefore")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                out.push((
                    format!(
                        "[compaction: {}k tokens]",
                        (u128::from(tokens) + 500) / 1000
                    ),
                    palette.accent_ink,
                    false,
                ));
            }
            "branch_summary" => {
                let summary = normalize_inline(
                    entry
                        .raw
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    160,
                );
                out.push(("[分支摘要] ".to_owned(), palette.status_warning, false));
                out.push((summary, palette.text_secondary, false));
            }
            "model_change" => {
                let mid = entry
                    .raw
                    .get("modelId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                out.push((format!("[model: {mid}]"), palette.text_muted, false));
            }
            "thinking_level_change" => {
                let lv = entry
                    .raw
                    .get("thinkingLevel")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                out.push((
                    format!("[thinking: {lv}]"),
                    palette.thinking_level_color(lv),
                    false,
                ));
            }
            "session_info" => {
                let name = entry.raw.get("name").and_then(Value::as_str).unwrap_or("");
                out.push((format!("[title: {name}]"), palette.text_muted, false));
            }
            "label" => {
                let lbl = entry
                    .raw
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("(已清除)");
                out.push((format!("[label: {lbl}]"), palette.text_muted, false));
            }
            other => {
                out.push((format!("[{other}]"), palette.text_muted, false));
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        frame: &mut Frame<'_>,
        dock_rect: Rect,
        preedit: Option<&str>,
        spinner_frame: usize,
        palette: TuiPalette,
        hits: &mut Vec<HitRegion>,
        left_rails: &mut Vec<(Rect, Rgb)>,
        outer_boxes: &mut Vec<OverlayBoxRect>,
        row_meta: &mut [RowRenderMeta],
    ) -> Option<(Rect, usize)> {
        if dock_rect.height < 5 || dock_rect.width < 20 {
            return None;
        }
        Clear.render(dock_rect, frame.buffer_mut());
        frame.render_widget(
            ratatui::widgets::Block::default()
                .style(Style::default().bg(palette.bg_workspace.to_ratatui())),
            dock_rect,
        );

        // Normative 5-tier scale inside tree dock (`T-16`/`T-20`, zero 11/13px):
        // Row 0 header & filter tabs -> 14px (`compact_text`), body/search/hints -> 12px (`caption_text`).
        for y in dock_rect.y..dock_rect.bottom() {
            if let Some(meta) = row_meta.get_mut(y as usize) {
                meta.compact_text = true;
                meta.caption_text = y > dock_rect.y;
            }
        }
        // Top separator above tree dock
        if dock_rect.y > 0
            && let Some(meta) = row_meta.get_mut((dock_rect.y - 1) as usize)
        {
            meta.bottom_rule = Some((dock_rect.x, dock_rect.right(), palette.border_strong));
        }

        let w = usize::from(dock_rect.width);
        let mut cursor_y = dock_rect.y;
        let has_modal = self.has_modal();

        // Row 0: Header ("分支树 (idx/total)") + 4 filter buttons
        let count_label = if self.filtered_nodes.is_empty() {
            "(0/0)".to_owned()
        } else {
            format!(
                "({}/{})",
                self.selected_index + 1,
                self.filtered_nodes.len()
            )
        };
        let left_title = " 分支树 ";
        let left_count = count_label;
        let mut filter_spans: Vec<(TuiTreeFilter, String, bool)> = Vec::new();
        let mut filters_w = 0usize;
        for f in TuiTreeFilter::ALL {
            let text = format!(" {} ", f.label());
            filters_w += text.width() + 1;
            filter_spans.push((f, text, f == self.filter));
        }
        let left_w = left_title.width() + left_count.width();
        let mut hdr_spans = vec![
            Span::styled(
                left_title,
                Style::default()
                    .fg(palette.text_primary.to_ratatui())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                left_count,
                Style::default().fg(palette.text_muted.to_ratatui()),
            ),
        ];
        if left_w + 2 + filters_w <= w {
            let pad = w - left_w - filters_w;
            hdr_spans.push(Span::raw(" ".repeat(pad)));
            let mut fx = dock_rect.x + (left_w + pad) as u16;
            for (f, text, active) in filter_spans {
                let tw = text.width() as u16;
                if active
                    && let Some(meta) = row_meta.get_mut(cursor_y as usize)
                {
                    meta.active_tab_underline =
                        Some((fx, fx.saturating_add(tw), palette.accent_ink));
                }
                let st = if active {
                    Style::default()
                        .fg(palette.accent_ink.to_ratatui())
                        .bg(palette.bg_hover.to_ratatui())
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(palette.text_muted.to_ratatui())
                };
                hdr_spans.push(Span::styled(text, st));
                hdr_spans.push(Span::raw(" "));
                if !has_modal {
                    hits.push(HitRegion::new(
                        Rect::new(fx, cursor_y, tw, 1),
                        HitAction::TreeSelectFilter(f.index()),
                    ));
                }
                fx = fx.saturating_add(tw + 1);
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(hdr_spans)),
            Rect::new(dock_rect.x, cursor_y, dock_rect.width, 1),
        );
        cursor_y += 1;

        // Row 1: Search bar
        let search_rect = Rect::new(dock_rect.x, cursor_y, dock_rect.width, 1);
        let search_prefix = " 搜索：";
        let shown_query = if !has_modal {
            preedit.unwrap_or(&self.search_query)
        } else {
            &self.search_query
        };
        let right_hint = "任意输入过滤 · Esc 清空 ";
        let prefix_w = search_prefix.width();
        let hint_w = right_hint.width();
        let query_budget = w.saturating_sub(prefix_w + hint_w + 2).max(4);
        let query_cut = truncate_to_width_ellipsis(shown_query, query_budget);
        let pad = w.saturating_sub(prefix_w + query_cut.width() + hint_w);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    search_prefix,
                    Style::default()
                        .fg(palette.text_muted.to_ratatui())
                        .bg(palette.bg_surface.to_ratatui()),
                ),
                Span::styled(
                    query_cut,
                    Style::default()
                        .fg(palette.accent_ink.to_ratatui())
                        .bg(palette.bg_surface.to_ratatui()),
                ),
                Span::styled(
                    " ".repeat(pad),
                    Style::default().bg(palette.bg_surface.to_ratatui()),
                ),
                Span::styled(
                    right_hint,
                    Style::default()
                        .fg(palette.text_muted.to_ratatui())
                        .bg(palette.bg_surface.to_ratatui()),
                ),
            ])),
            search_rect,
        );
        outer_boxes.push(OverlayBoxRect {
            x: search_rect.x,
            y: search_rect.y,
            w: search_rect.width,
            h: 1,
            border_color: palette.border_strong,
            divider_y: None,
            divider_color: None,
        });
        let mut input_geometry = if !has_modal {
            Some((search_rect, prefix_w))
        } else {
            None
        };
        cursor_y += 1;

        // Reserve bottom 1 row for hints / navigating status
        let hint_y = dock_rect.bottom().saturating_sub(1);
        let list_h = hint_y.saturating_sub(cursor_y);
        let list_rect = Rect::new(dock_rect.x, cursor_y, dock_rect.width, list_h);
        self.last_visible_rows = usize::from(list_h).max(1);

        if list_h > 0 {
            if self.loading {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        format!(
                            "  {} 正在加载会话分支树…",
                            BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()]
                        ),
                        Style::default().fg(palette.text_secondary.to_ratatui()),
                    ))),
                    list_rect,
                );
            } else if let Some(ref err) = self.error {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        truncate_to_width_ellipsis(&format!("  加载分支树失败：{err}"), w),
                        Style::default().fg(palette.status_danger.to_ratatui()),
                    ))),
                    list_rect,
                );
            } else if self.filtered_nodes.is_empty() {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        "  无匹配分支节点",
                        Style::default().fg(palette.text_muted.to_ratatui()),
                    ))),
                    list_rect,
                );
            } else {
                let visible_rows = usize::from(list_h);
                let total = self.filtered_nodes.len();
                let start = if total <= visible_rows {
                    0
                } else {
                    self.selected_index
                        .saturating_sub(visible_rows / 2)
                        .min(total - visible_rows)
                };
                let end = (start + visible_rows).min(total);

                // Compute horizontal pan so deep branches stay readable with fixed 2-col cursor gutter
                let gutter_w = 2usize;
                let viewport_w = w.saturating_sub(gutter_w);
                let mut rows_built = Vec::with_capacity(end - start);
                let mut max_body_w = 0usize;
                let mut selected_anchor = 0usize;

                for idx in start..end {
                    let flat = &self.filtered_nodes[idx];
                    let entry = &self.entries[flat.entry_idx];
                    let is_sel = idx == self.selected_index;
                    let is_leaf = self.leaf_id.as_deref() == Some(entry.id.as_str());
                    let is_folded = self.folded_ids.contains(&entry.id);
                    let foldable = self.is_foldable(&entry.id);

                    let display_indent = if self.multiple_roots {
                        flat.indent.saturating_sub(1)
                    } else {
                        flat.indent
                    };
                    let shows_conn = flat.show_connector && !flat.is_virtual_root_child;
                    let conn_pos = if shows_conn {
                        Some(display_indent.saturating_sub(1))
                    } else {
                        None
                    };
                    let total_chars = display_indent * 3;
                    let mut prefix_spans: Vec<(String, Rgb, bool)> = Vec::new();
                    let mut fold_col_in_body: Option<usize> = None;

                    let mut plain_buf = String::new();
                    for c_idx in 0..total_chars {
                        let lvl = c_idx / 3;
                        let pos_in_lvl = c_idx % 3;
                        if let Some(g) = flat.gutters.iter().find(|g| g.level == lvl) {
                            plain_buf.push(if pos_in_lvl == 0 && g.show {
                                '│'
                            } else {
                                ' '
                            });
                        } else if conn_pos == Some(lvl) {
                            if pos_in_lvl == 0 {
                                plain_buf.push(if flat.is_last { '└' } else { '├' });
                            } else if pos_in_lvl == 1 {
                                if is_folded {
                                    if !plain_buf.is_empty() {
                                        prefix_spans.push((
                                            std::mem::take(&mut plain_buf),
                                            palette.text_muted,
                                            false,
                                        ));
                                    }
                                    fold_col_in_body = Some(c_idx);
                                    prefix_spans.push(("⊞".to_owned(), palette.accent_ink, false));
                                } else if foldable {
                                    fold_col_in_body = Some(c_idx);
                                    plain_buf.push('⊟');
                                } else {
                                    plain_buf.push('─');
                                }
                            } else {
                                plain_buf.push(' ');
                            }
                        } else {
                            plain_buf.push(' ');
                        }
                    }
                    if !plain_buf.is_empty() {
                        prefix_spans.push((plain_buf, palette.text_muted, false));
                    }
                    if is_folded && !shows_conn {
                        let col_now: usize = prefix_spans.iter().map(|(t, _, _)| t.width()).sum();
                        fold_col_in_body = Some(col_now);
                        prefix_spans.push(("⊞ ".to_owned(), palette.accent_ink, false));
                    }
                    // Every expanded non-summary node gets a geometric `5×5px` `$accent-ink` dot
                    // (`IoYJe > SYWJO > kJ1TG > conn_dot`), painted via `row_meta.tree_dot`.
                    let dot_col_in_body = if !is_folded && entry.entry_type != "branch_summary" {
                        let col_now: usize = prefix_spans.iter().map(|(t, _, _)| t.width()).sum();
                        prefix_spans.push(("  ".to_owned(), palette.accent_ink, false));
                        Some(col_now)
                    } else {
                        None
                    };

                    let anchor_col: usize = prefix_spans.iter().map(|(t, _, _)| t.width()).sum();
                    let mut body_spans = prefix_spans;
                    body_spans.extend(self.display_segments(entry, palette));

                    let badge = if is_leaf {
                        Some(("当前".to_owned(), palette.accent_ink))
                    } else if is_folded {
                        let hidden = self.hidden_counts.get(&entry.id).copied().unwrap_or(0);
                        (hidden > 0).then(|| (format!("+{hidden}"), palette.text_muted))
                    } else {
                        None
                    };

                    let body_w: usize = body_spans.iter().map(|(t, _, _)| t.width()).sum();
                    max_body_w = max_body_w.max(body_w);
                    if is_sel {
                        selected_anchor = anchor_col;
                    }
                    rows_built.push((
                        idx,
                        entry.id.clone(),
                        is_sel,
                        body_spans,
                        badge,
                        fold_col_in_body,
                        dot_col_in_body,
                    ));
                }

                let max_hscroll = max_body_w.saturating_sub(viewport_w);
                let mut hscroll = 0usize;
                if max_hscroll > 0 {
                    let min_vis = (viewport_w / 3).clamp(4, 20);
                    if selected_anchor > viewport_w.saturating_sub(min_vis) {
                        let ctx_w = (viewport_w / 4).clamp(2, 12);
                        hscroll = selected_anchor.saturating_sub(ctx_w).min(max_hscroll);
                    }
                }

                let mut rendered_lines = Vec::with_capacity(rows_built.len());
                for (rel_y, (idx, entry_id, is_sel, body_spans, badge, fold_col, dot_col)) in
                    rows_built.into_iter().enumerate()
                {
                    let screen_y = list_rect.y + rel_y as u16;
                    let row_bg = if is_sel {
                        palette.bg_hover
                    } else {
                        palette.bg_workspace
                    };
                    if is_sel {
                        left_rails
                            .push((Rect::new(list_rect.x, screen_y, 1, 1), palette.accent_ink));
                    }

                    let badge_w = badge.as_ref().map_or(0, |(b, _)| b.width() + 2);
                    let body_budget = viewport_w.saturating_sub(badge_w);
                    if let Some(dc) = dot_col
                        && dc >= hscroll
                        && dc - hscroll < body_budget
                        && let Some(meta) = row_meta.get_mut(screen_y as usize)
                    {
                        meta.tree_dot = Some((
                            list_rect.x + (gutter_w + (dc - hscroll)) as u16,
                            palette.accent_ink,
                        ));
                    }
                    let sliced = slice_styled_spans(&body_spans, hscroll, body_budget);
                    let sliced_w: usize = sliced.iter().map(|(t, _, _)| t.width()).sum();

                    let mut line_spans = Vec::new();
                    if is_sel {
                        line_spans.push(Span::styled(
                            "› ",
                            Style::default()
                                .fg(palette.accent_ink.to_ratatui())
                                .bg(row_bg.to_ratatui())
                                .add_modifier(Modifier::BOLD),
                        ));
                    } else {
                        line_spans
                            .push(Span::styled("  ", Style::default().bg(row_bg.to_ratatui())));
                    }

                    for (text, fg, bold) in sliced {
                        let mut st = Style::default().fg(fg.to_ratatui()).bg(row_bg.to_ratatui());
                        if bold || is_sel {
                            st = st.add_modifier(Modifier::BOLD);
                        }
                        line_spans.push(Span::styled(text, st));
                    }

                    let used = gutter_w + sliced_w;
                    if let Some((badge_text, badge_fg)) = badge {
                        let pad = w.saturating_sub(used + badge_text.width() + 1);
                        if pad > 0 {
                            line_spans.push(Span::styled(
                                " ".repeat(pad),
                                Style::default().bg(row_bg.to_ratatui()),
                            ));
                        }
                        line_spans.push(Span::styled(
                            format!("{badge_text} "),
                            Style::default()
                                .fg(badge_fg.to_ratatui())
                                .bg(row_bg.to_ratatui()),
                        ));
                    } else {
                        let pad = w.saturating_sub(used);
                        if pad > 0 {
                            line_spans.push(Span::styled(
                                " ".repeat(pad),
                                Style::default().bg(row_bg.to_ratatui()),
                            ));
                        }
                    }

                    rendered_lines.push(Line::from(line_spans));

                    if !has_modal {
                        hits.push(HitRegion::new(
                            Rect::new(list_rect.x, screen_y, list_rect.width, 1),
                            HitAction::TreeSelectRow(idx),
                        ));
                        if let Some(fc) = fold_col
                            && fc >= hscroll
                            && fc - hscroll < body_budget
                        {
                            let fx = list_rect.x + (gutter_w + (fc - hscroll)) as u16;
                            hits.push(HitRegion::new(
                                Rect::new(fx.saturating_sub(1), screen_y, 3, 1),
                                HitAction::TreeToggleFold(entry_id),
                            ));
                        }
                    }
                }
                frame.render_widget(Paragraph::new(rendered_lines), list_rect);
            }
        }

        // Bottom hint / navigating status row
        if hint_y > dock_rect.y
            && let Some(meta) = row_meta.get_mut((hint_y - 1) as usize)
        {
            meta.bottom_rule = Some((dock_rect.x, dock_rect.right(), palette.border_subtle));
        }
        let hint_rect = Rect::new(dock_rect.x, hint_y, dock_rect.width, 1);
        if let TreeModalState::Navigating {
            summarize,
            started_at,
            ..
        } = &self.modal
        {
            let spin = BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()];
            let secs = started_at.elapsed().as_secs_f32();
            let left = if *summarize {
                format!(" {spin} 正在总结离开分支… {secs:.1}s")
            } else {
                format!(" {spin} 正在切换分支…")
            };
            let right = "Esc 中止并返回分支树 ";
            let pad = w.saturating_sub(left.width() + right.width());
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        left,
                        Style::default()
                            .fg(palette.accent_ink.to_ratatui())
                            .bg(palette.bg_surface.to_ratatui()),
                    ),
                    Span::styled(
                        " ".repeat(pad),
                        Style::default().bg(palette.bg_surface.to_ratatui()),
                    ),
                    Span::styled(
                        right,
                        Style::default()
                            .fg(palette.text_muted.to_ratatui())
                            .bg(palette.bg_surface.to_ratatui()),
                    ),
                ])),
                hint_rect,
            );
        } else {
            let hint_text = " ↑↓ 移动 · ←→ 翻页 · Ctrl+←/→ 折展 · Enter 回退 · Ctrl+C 复制 · Tab 过滤 · Esc 返回";
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_to_width_ellipsis(hint_text, w),
                    Style::default().fg(palette.text_muted.to_ratatui()),
                ))),
                hint_rect,
            );
        }

        // Centered minimalist 3-option / custom summary modals are rendered as native GPUI overlays
        // over a full-workspace frosted scrim (`SdLZG`); suppress underlying tree hits while open.
        if matches!(
            self.modal,
            TreeModalState::ConfirmNavigate { .. } | TreeModalState::CustomSummaryInput { .. }
        ) {
            hits.clear();
            input_geometry = None;
        }

        input_geometry
    }
}

fn has_text_content(content: Option<&Value>) -> bool {
    match content {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(arr)) => arr.iter().any(|b| {
            b.get("type").and_then(Value::as_str) == Some("text")
                && b.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.trim().is_empty())
        }),
        _ => false,
    }
}

fn extract_text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => {
            let mut out = String::new();
            for b in arr {
                if b.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = b.get("text").and_then(Value::as_str)
                {
                    out.push_str(t);
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn normalize_inline(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        let mapped = if ch == '\n' || ch == '\r' || ch == '\t' {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
        if out.chars().count() >= max_chars {
            break;
        }
    }
    out
}

fn format_tool_call(name: &str, args: &Value) -> String {
    match name {
        "read" | "write" | "edit" => {
            let path = args
                .get("path")
                .or_else(|| args.get("file_path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            format!("[{name}: {}]", normalize_inline(path, 50))
        }
        "bash" => {
            let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
            format!("[bash: {}]", normalize_inline(cmd, 50))
        }
        _ => {
            if let Some(scope) = args.get("scope").and_then(Value::as_str) {
                format!("[{name}: {scope}]")
            } else if let Some(obj) = args.as_object()
                && !obj.is_empty()
            {
                let s = serde_json::to_string(obj).unwrap_or_default();
                format!("[{name}: {}]", normalize_inline(&s, 40))
            } else {
                format!("[{name}]")
            }
        }
    }
}

fn slice_styled_spans(
    spans: &[(String, Rgb, bool)],
    skip_cols: usize,
    max_cols: usize,
) -> Vec<(String, Rgb, bool)> {
    if max_cols == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut col = 0usize;
    let mut taken = 0usize;
    for (text, fg, bold) in spans {
        let mut buf = String::new();
        for ch in text.chars() {
            let cw = ch.width().unwrap_or(0);
            if col + cw <= skip_cols {
                col += cw;
                continue;
            }
            if col < skip_cols {
                // Wide character partially scrolled off left edge: replace with space
                let vis = (col + cw).saturating_sub(skip_cols).min(max_cols - taken);
                for _ in 0..vis {
                    buf.push(' ');
                }
                taken += vis;
                col += cw;
                continue;
            }
            if taken + cw > max_cols {
                break;
            }
            buf.push(ch);
            taken += cw;
            col += cw;
        }
        if !buf.is_empty() {
            out.push((buf, *fg, *bold));
        }
        if taken >= max_cols {
            break;
        }
    }
    out
}

#[test]
fn compaction_tokens_round_without_overflow() {
    let mut panel = TuiTreePanel::new_loading("s".into());
    panel.push_raw_entry(
        &serde_json::json!({"id":"a", "type":"compaction","tokensBefore":u64::MAX}),
        None,
    );
    assert_eq!(
        panel.display_segments(&panel.entries[0], TuiPalette::light())[0].0,
        "[compaction: 18446744073709552k tokens]"
    );
}
