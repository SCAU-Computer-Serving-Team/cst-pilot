use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use cst_client::{ToolCallInput, ToolCardView, ToolResultInput, map_tool};
use serde_json::Value;

use crate::markdown::{MarkdownRenderedLine, render_markdown_lines};
use crate::theme::{ResolvedTuiTheme, TuiPalette};

const MAX_BLOCKS: usize = 192;
const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_BLOCK_BYTES: usize = 32 * 1024;
const MAX_BLOCK_LINES: usize = 512;
const MAX_TOOL_CARDS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BlockKey {
    session: String,
    branch: u64,
    block: String,
    content: Arc<str>,
    width: usize,
    theme: ResolvedTuiTheme,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ToolCardKey {
    session: String,
    branch: u64,
    call_id: String,
}

struct CachedToolCard {
    is_error: bool,
    raw_text: String,
    details: Option<Value>,
    image_count: usize,
    card: Arc<ToolCardView>,
}

/// Only committed text layout and completed tool projections are cached.
/// Decorations tied to live tool state and secrets are rebuilt separately.
#[derive(Default)]
pub(crate) struct BlockLayoutCache {
    entries: HashMap<BlockKey, Arc<[MarkdownRenderedLine]>>,
    insertion_order: VecDeque<BlockKey>,
    source_bytes: usize,
    tool_cards: HashMap<ToolCardKey, CachedToolCard>,
    tool_card_order: VecDeque<ToolCardKey>,
    pub(crate) branch: u64,
}

impl BlockLayoutCache {
    pub(crate) fn branch_changed(&mut self) {
        self.branch = self.branch.wrapping_add(1);
    }

    pub(crate) fn tool_card(
        &mut self,
        session: &str,
        call: &ToolCallInput,
        result: &ToolResultInput,
    ) -> Arc<ToolCardView> {
        if call.id.is_empty() {
            return Arc::new(map_tool(call, result));
        }
        let key = ToolCardKey {
            session: session.to_owned(),
            branch: self.branch,
            call_id: call.id.clone(),
        };
        if let Some(cached) = self.tool_cards.get(&key)
            && cached.is_error == result.is_error
            && cached.image_count == result.images.len()
            && cached.raw_text == result.raw_text
            && cached.details == result.details
        {
            return Arc::clone(&cached.card);
        }
        let card = Arc::new(map_tool(call, result));
        if !self.tool_cards.contains_key(&key) {
            while self.tool_cards.len() >= MAX_TOOL_CARDS {
                let Some(oldest) = self.tool_card_order.pop_front() else {
                    break;
                };
                self.tool_cards.remove(&oldest);
            }
            self.tool_card_order.push_back(key.clone());
        }
        self.tool_cards.insert(
            key,
            CachedToolCard {
                is_error: result.is_error,
                raw_text: result.raw_text.clone(),
                details: result.details.clone(),
                image_count: result.images.len(),
                card: Arc::clone(&card),
            },
        );
        card
    }

    pub(crate) fn markdown(
        &mut self,
        session: &str,
        block: &str,
        content: &str,
        width: usize,
        palette: TuiPalette,
    ) -> Arc<[MarkdownRenderedLine]> {
        if content.len() > MAX_BLOCK_BYTES {
            return render_markdown_lines(content, width, palette).into();
        }
        let key = BlockKey {
            session: session.to_owned(),
            branch: self.branch,
            block: block.to_owned(),
            content: Arc::from(content),
            width,
            theme: palette.mode,
        };
        if let Some(lines) = self.entries.get(&key) {
            return lines.clone();
        }
        let lines: Arc<[MarkdownRenderedLine]> =
            render_markdown_lines(content, width, palette).into();
        if lines.len() <= MAX_BLOCK_LINES {
            while self.entries.len() >= MAX_BLOCKS
                || self.source_bytes + content.len() > MAX_SOURCE_BYTES
            {
                let Some(oldest) = self.insertion_order.pop_front() else {
                    break;
                };
                self.source_bytes -= oldest.content.len();
                self.entries.remove(&oldest);
            }
            self.source_bytes += content.len();
            self.insertion_order.push_back(key.clone());
            self.entries.insert(key, lines.clone());
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_untouched_blocks_and_invalidates_branch_content_width_and_theme() {
        let mut cache = BlockLayoutCache::default();
        let dark = TuiPalette::dark();
        let original = cache.markdown("s", "entry", "中文 **正文**", 60, dark);
        assert!(Arc::ptr_eq(
            &original,
            &cache.markdown("s", "entry", "中文 **正文**", 60, dark)
        ));
        for changed in [
            cache.markdown("other", "entry", "中文 **正文**", 60, dark),
            cache.markdown("s", "entry", "中文 **正文**", 61, dark),
            cache.markdown("s", "entry", "中文 **正文**", 60, TuiPalette::light()),
            cache.markdown("s", "entry", "中文 **正文** 更新", 60, dark),
        ] {
            assert!(!Arc::ptr_eq(&original, &changed));
        }
        cache.branch_changed();
        assert!(!Arc::ptr_eq(
            &original,
            &cache.markdown("s", "entry", "中文 **正文**", 60, dark)
        ));
    }

    #[test]
    fn enforces_capacity() {
        let mut cache = BlockLayoutCache::default();
        for i in 0..MAX_BLOCKS + 20 {
            cache.markdown("s", &i.to_string(), "some text", 40, TuiPalette::dark());
        }
        assert_eq!(cache.entries.len(), MAX_BLOCKS);
        assert_eq!(cache.insertion_order.len(), MAX_BLOCKS);
    }
}
