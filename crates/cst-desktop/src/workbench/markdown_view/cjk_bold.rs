use std::ops::Range;

use gpui::{
    App, FontWeight, HighlightStyle, ParentElement as _, SharedString, Styled as _, StyledText,
    Window, div,
};
use gpui_kit::base::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast,
};

/// Repairs simple emphasis left as literal prose by CommonMark. The Markdown source
/// and its byte offsets stay intact for streaming, copying, and link handling.
pub(super) struct CjkBold;

impl MarkdownPlugin for CjkBold {
    fn name(&self) -> &str {
        "cst-cjk-bold"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let source = cx.node_source(node)?;
        let position = node.position()?;
        let at = position.start.offset;
        let strong = match node {
            markdown_ast::Node::Text(text) if source == text.value => false,
            markdown_ast::Node::Strong(node)
                if matches!(node.children.as_slice(), [markdown_ast::Node::Text(_)]) =>
            {
                true
            }
            _ => return None,
        };
        // Autolink labels can also be Text nodes.
        if !source.contains("**") || cx.source()[..at].ends_with('<') {
            return None;
        }
        let (display, marks) = if !strong && let Some(repair) = cjk_bold_prose(source) {
            repair
        } else {
            let line_start = cx.source()[..at].rfind('\n').map_or(0, |i| i + 1);
            let line = cx.source()[line_start..].split('\n').next()?;
            let span = at - line_start..position.end.offset - line_start;
            // Two CJK pairs can be misread as a single Strong node between two
            // literal Text nodes. Only repair across nodes in simple prose.
            let prose = line.trim_start_matches([' ', '\t', '>']);
            if prose.contains(['[', ']', '<', '>', '`', '\\', '&', '_', '~']) {
                return None;
            }
            let ranges = cjk_bold_ranges(line);
            if strong
                && !(ranges.iter().any(|mark| mark.end == span.start)
                    && ranges.iter().any(|mark| mark.start == span.end))
            {
                return None;
            }
            render_prose_slice(line, span, &ranges)?
        };
        Some(
            MarkdownNode::new(self.name(), marks)
                .text(display)
                .markdown(source.to_owned()),
        )
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        let marks = node.data::<Vec<Range<usize>>>()?;
        let style = context.text_style();
        let highlights = marks.iter().cloned().map(|range| {
            (
                range,
                HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            )
        });
        Some(InlineElement::new(
            div()
                .font(style.font())
                .text_size(context.font_size())
                .line_height(context.line_height())
                .text_color(style.color)
                .child(
                    StyledText::new(SharedString::from(node.as_text().to_owned()))
                        .with_highlights(highlights),
                ),
        ))
    }
}

fn cjk_punctuation(ch: char) -> bool {
    "。，、：；！？（）《》「」『』【】“”‘’—…·".contains(ch)
}

fn word(ch: char) -> bool {
    !ch.is_whitespace() && !cjk_punctuation(ch) && !ch.is_ascii_punctuation()
}

fn cjk_bold_prose(source: &str) -> Option<(String, Vec<Range<usize>>)> {
    render_prose_slice(source, 0..source.len(), &cjk_bold_ranges(source))
}

fn cjk_bold_ranges(source: &str) -> Vec<Range<usize>> {
    if !source.contains("**") || source.contains(['\n', '\r', '\\', '`']) || source.contains("://")
    {
        return Vec::new();
    }
    let mut delimiters = source
        .match_indices("**")
        .map(|(offset, _)| offset)
        .peekable();
    let mut marks = Vec::new();
    while let Some(open) = delimiters.next() {
        let Some(&close) = delimiters.peek() else {
            break;
        };
        let inner = &source[open + 2..close];
        if inner.is_empty()
            || inner.contains('*')
            || inner.starts_with(char::is_whitespace)
            || inner.ends_with(char::is_whitespace)
            || source[..open].ends_with('*')
            || source[close + 2..].starts_with('*')
        {
            continue;
        }
        let blocked_open = source[..open].chars().next_back().is_some_and(word)
            && inner.starts_with(cjk_punctuation);
        let blocked_close = source[close + 2..].chars().next().is_some_and(word)
            && inner.ends_with(cjk_punctuation);
        if blocked_open || blocked_close {
            delimiters.next();
            marks.push(open + 2..close);
        }
    }
    marks
}

fn render_prose_slice(
    source: &str,
    span: Range<usize>,
    ranges: &[Range<usize>],
) -> Option<(String, Vec<Range<usize>>)> {
    let original = source.get(span.clone())?;
    let mut copied = span.start;
    let mut display = String::new();
    let mut marks = Vec::new();
    for mark in ranges {
        let start = (mark.start - 2).max(span.start);
        let end = (mark.end + 2).min(span.end);
        if start >= end {
            continue;
        }
        display.push_str(&source[copied..start]);
        let inner_start = mark.start.max(start);
        let inner_end = mark.end.min(end);
        if inner_start < inner_end {
            let start = display.len();
            display.push_str(&source[inner_start..inner_end]);
            marks.push(start..display.len());
        }
        copied = end;
    }
    if copied == span.start {
        return None;
    }
    display.push_str(&source[copied..span.end]);
    (!display.is_empty() && (display != original || !marks.is_empty())).then_some((display, marks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::text::{MarkdownExtensions, SelectionFormat, TextView, TextViewState};
    use gpui_kit::test::{TestAppContextExt, TestWindowExt};

    struct MarkdownFixture(gpui::Entity<TextViewState>);

    impl gpui::Render for MarkdownFixture {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            TextView::new(&self.0)
                .selection_format(SelectionFormat::SourceAcrossStyles)
                .markdown_extensions(MarkdownExtensions::default().plugin(CjkBold))
        }
    }

    #[gpui_kit::test]
    async fn source_copy_and_code_survive_cjk_emphasis_during_streaming(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui::AppContext as _;
        cx.update(gpui_kit::init);
        let mut store = super::super::MarkdownStreamStore::default();
        let prefix = "**建议。**";
        let state = cx.update(|cx| store.sync_entry("stream", prefix, cx));
        let window_state = state.clone();
        let window = cx
            .add_window(move |_, _| MarkdownFixture(window_state))
            .into();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let source = format!(
            "{prefix}下一步包含**「重点」**与\n\n[链接](https://example.com/a**（示例）**b) <https://example.com/a**（示例）**b>\n\n> ```\n> **代码。**原样\n> ```\n"
        );
        let appended = cx.update(|cx| store.sync_entry("stream", &source, cx));
        assert_eq!(state.entity_id(), appended.entity_id());
        cx.wait_for(window, std::time::Duration::from_secs(2), |_, cx| {
            state.read(cx).rendered_text().source() == source
        })
        .await;
        cx.update(|cx| {
            state.update(cx, |state, cx| state.select_all(cx));
            let state = state.read(cx);
            assert_eq!(state.selected_text(), source);
            let rendered = state.rendered_text();
            assert!(
                rendered.as_str().contains("建议。下一步包含「重点」与"),
                "{rendered:?}: {}",
                rendered.as_str()
            );
            assert!(rendered.as_str().contains("**代码。**原样"));
            assert!(
                rendered
                    .as_str()
                    .contains("https://example.com/a**（示例）**b")
            );
        });
    }

    #[test]
    fn marks_only_cjk_delimiters_in_literal_prose() {
        let (display, marks) = cjk_bold_prose("**建议。**下一步包含**「重点」**与").unwrap();
        assert_eq!(display, "建议。下一步包含「重点」与");
        assert_eq!(
            marks
                .into_iter()
                .map(|mark| &display[mark])
                .collect::<Vec<_>>(),
            ["建议。", "「重点」"]
        );
        for source in [
            "**正常加粗** 普通文本",
            "`**代码。**原样`",
            "https://example.com/a**（示例）**b",
        ] {
            assert!(cjk_bold_prose(source).is_none());
        }
    }
}
