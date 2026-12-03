use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::markdown::{MarkdownRenderedLine, render_markdown_lines};
use crate::theme::{ResolvedTuiTheme, TuiPalette};

const MAX_BLOCKS: usize = 192;
const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_BLOCK_BYTES: usize = 32 * 1024;
const MAX_BLOCK_LINES: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BlockKey {
    session: String,
    branch: u64,
    block: String,
    content: Arc<str>,
    width: usize,
    theme: ResolvedTuiTheme,
}

/// Only committed text layout is cached. Decorations tied to live tool state and
/// secrets are rebuilt separately.
#[derive(Default)]
pub(crate) struct BlockLayoutCache {
    entries: HashMap<BlockKey, Arc<[MarkdownRenderedLine]>>,
    insertion_order: VecDeque<BlockKey>,
    source_bytes: usize,
    pub(crate) branch: u64,
}

impl BlockLayoutCache {
    pub(crate) fn branch_changed(&mut self) {
        self.branch = self.branch.wrapping_add(1);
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
