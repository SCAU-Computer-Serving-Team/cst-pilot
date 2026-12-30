use std::collections::HashMap;

use cst_tui::Rgb;
use gpui::{Pixels, ShapedLine, SharedString, TextRun, Window};

const MAX_RUNS: usize = 4096;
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
    pub(super) font_weight_bits: u32,
    pub(super) columns: u16,
    pub(super) wide: bool,
    pub(super) monospaced: bool,
    pub(super) font_size_bits: u32,
}

struct LruSlot<K, V> {
    key: K,
    value: V,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Fixed-capacity O(1) intrusive LRU cache backed by a flat `Vec` (zero `unsafe`, zero per-hit
/// allocations once warmed up). Prevents cache thrashing when scrolling back and forth across
/// ultra-long TUI conversations.
struct IntrusiveLru<K, V> {
    capacity: usize,
    slots: Vec<LruSlot<K, V>>,
    index: HashMap<K, usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl<K: Eq + std::hash::Hash + Clone, V> IntrusiveLru<K, V> {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            slots: Vec::new(),
            index: HashMap::new(),
            head: None,
            tail: None,
        }
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
        self.head = None;
        self.tail = None;
    }

    fn get(&mut self, key: &K) -> Option<&V> {
        let slot = *self.index.get(key)?;
        self.move_to_head(slot);
        Some(&self.slots[slot].value)
    }

    fn insert(&mut self, key: K, value: V) {
        if let Some(&slot) = self.index.get(&key) {
            self.slots[slot].value = value;
            self.move_to_head(slot);
            return;
        }
        if self.slots.len() < self.capacity {
            let slot = self.slots.len();
            self.slots.push(LruSlot {
                key: key.clone(),
                value,
                prev: None,
                next: self.head,
            });
            if let Some(old_head) = self.head {
                self.slots[old_head].prev = Some(slot);
            } else {
                self.tail = Some(slot);
            }
            self.head = Some(slot);
            self.index.insert(key, slot);
            return;
        }

        // Reuse the least-recently-used tail slot in-place (zero allocation).
        let Some(evict) = self.tail else {
            return;
        };
        let old_key = std::mem::replace(&mut self.slots[evict].key, key.clone());
        self.index.remove(&old_key);
        self.slots[evict].value = value;
        self.index.insert(key, evict);
        self.move_to_head(evict);
    }

    fn move_to_head(&mut self, slot: usize) {
        if self.head == Some(slot) {
            return;
        }
        let prev = self.slots[slot].prev;
        let next = self.slots[slot].next;
        if let Some(p) = prev {
            self.slots[p].next = next;
        }
        if let Some(n) = next {
            self.slots[n].prev = prev;
        } else {
            self.tail = prev;
        }
        self.slots[slot].prev = None;
        self.slots[slot].next = self.head;
        if let Some(old_head) = self.head {
            self.slots[old_head].prev = Some(slot);
        } else {
            self.tail = Some(slot);
        }
        self.head = Some(slot);
    }
}

pub(super) struct ViewportShapeCache {
    environment: Option<ShapeEnvironment>,
    runs: IntrusiveLru<RowRunKey, ShapedLine>,
}

impl Default for ViewportShapeCache {
    fn default() -> Self {
        Self {
            environment: None,
            runs: IntrusiveLru::with_capacity(MAX_RUNS),
        }
    }
}

impl ViewportShapeCache {
    pub(super) fn update_environment(&mut self, environment: ShapeEnvironment) {
        if self.environment.as_ref() != Some(&environment) {
            self.environment = Some(environment);
            self.runs.clear();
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
            self.runs.insert(key, line.clone());
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::IntrusiveLru;

    #[test]
    fn intrusive_lru_promotes_hits_and_evicts_least_recently_used() {
        let mut lru = IntrusiveLru::with_capacity(3);
        lru.insert("a", 1);
        lru.insert("b", 2);
        lru.insert("c", 3);
        // Touch "a" so "b" becomes least recently used.
        assert_eq!(lru.get(&"a"), Some(&1));
        lru.insert("d", 4);
        assert_eq!(lru.get(&"b"), None);
        assert_eq!(lru.get(&"a"), Some(&1));
        assert_eq!(lru.get(&"c"), Some(&3));
        assert_eq!(lru.get(&"d"), Some(&4));
    }

    #[test]
    fn row_run_key_distinguishes_final_font_weight_for_same_modifiers() {
        use super::RowRunKey;
        use cst_tui::Rgb;
        use gpui::{FontWeight, SharedString};

        let make_key = |weight: FontWeight| RowRunKey {
            text: SharedString::from("中"),
            foreground: Rgb {
                r: 255,
                g: 255,
                b: 255,
            },
            modifiers: 1,
            font_weight_bits: weight.0.to_bits(),
            columns: 2,
            wide: true,
            monospaced: false,
            font_size_bits: 16.0_f32.to_bits(),
        };

        let medium_key = make_key(FontWeight::MEDIUM);
        let semibold_key = make_key(FontWeight::SEMIBOLD);
        assert_ne!(medium_key, semibold_key);

        let mut lru = IntrusiveLru::with_capacity(4);
        lru.insert(medium_key.clone(), "medium");
        assert_eq!(lru.get(&semibold_key), None);
        lru.insert(semibold_key.clone(), "semibold");
        assert_eq!(lru.get(&medium_key), Some(&"medium"));
        assert_eq!(lru.get(&semibold_key), Some(&"semibold"));
    }
}
