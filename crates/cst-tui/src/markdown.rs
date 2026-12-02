use markdown::mdast::Node;
use markdown::{Constructs, ParseOptions};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr;

use crate::theme::{Rgb, TuiPalette};

#[derive(Debug, Clone)]
pub struct CopySlice {
    pub text: String,
    pub start_col: usize,
    pub soft_continuation: bool,
}

/// Output line from Markdown layout, optionally carrying a `[Copy]` tag target for fenced code blocks.
#[derive(Debug, Clone)]
pub struct MarkdownRenderedLine {
    pub line: Line<'static>,
    pub copy_tag: Option<(u16, u16, String)>,
    pub copy_slice: Option<CopySlice>,
}

impl MarkdownRenderedLine {
    pub fn plain(line: Line<'static>) -> Self {
        Self {
            line,
            copy_tag: None,
            copy_slice: None,
        }
    }

    fn mapped(line: Line<'static>, copy_slice: CopySlice) -> Self {
        Self {
            line,
            copy_tag: None,
            copy_slice: Some(copy_slice),
        }
    }
}

/// Renders GFM Markdown into wrapped Ratatui lines using the workspace `markdown = "1.0.0"` AST.
/// Follows `DESIGN.md`: restrained 3-color code highlighting and borderless-column horizontal tables.
pub fn render_markdown_lines(
    source: &str,
    max_width: usize,
    palette: TuiPalette,
) -> Vec<MarkdownRenderedLine> {
    let width = max_width.max(12);
    if source.trim().is_empty() {
        return Vec::new();
    }
    let opts = ParseOptions {
        constructs: Constructs::gfm(),
        ..ParseOptions::default()
    };
    let Ok(ast) = markdown::to_mdast(source, &opts) else {
        return wrap_plain_text(
            source,
            width,
            Style::default().fg(palette.text_primary.to_ratatui()),
        )
        .into_iter()
        .map(MarkdownRenderedLine::plain)
        .collect();
    };
    let mut out = Vec::new();
    if let Node::Root(root) = ast {
        for (idx, child) in root.children.iter().enumerate() {
            if idx > 0 && !out.is_empty() {
                out.push(MarkdownRenderedLine::plain(Line::default()));
            }
            render_block(child, width, 0, palette, &mut out);
        }
    }
    out
}

fn render_block(
    node: &Node,
    width: usize,
    indent: usize,
    palette: TuiPalette,
    out: &mut Vec<MarkdownRenderedLine>,
) {
    let avail = width.saturating_sub(indent).max(8);
    let prefix = " ".repeat(indent);
    match node {
        Node::Heading(h) => {
            let mut spans = Vec::new();
            let hashes = "#".repeat(h.depth as usize);
            let h_style = if h.depth <= 5 {
                Style::default()
                    .fg(palette.accent_ink.to_ratatui())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(palette.text_secondary.to_ratatui())
                    .add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled(format!("{hashes} "), h_style));
            collect_inline(&h.children, h_style, palette, &mut spans);
            out.extend(
                wrap_mapped(&spans, avail, &prefix, &prefix)
                    .into_iter()
                    .map(|(line, copy)| MarkdownRenderedLine::mapped(line, copy)),
            );
            if h.depth == 1 {
                out.push(MarkdownRenderedLine::plain(Line::from(Span::styled(
                    format!("{prefix}{}", "─".repeat(avail)),
                    Style::default().fg(palette.border_subtle.to_ratatui()),
                ))));
            }
        }
        Node::Paragraph(p) => {
            let base = Style::default().fg(palette.text_primary.to_ratatui());
            let mut spans = Vec::new();
            collect_inline(&p.children, base, palette, &mut spans);
            out.extend(
                wrap_mapped(&spans, avail, &prefix, &prefix)
                    .into_iter()
                    .map(|(line, copy)| MarkdownRenderedLine::mapped(line, copy)),
            );
        }
        Node::Blockquote(bq) => {
            let bar_style = Style::default().fg(palette.border_strong.to_ratatui());
            let mut inner = Vec::new();
            for (i, ch) in bq.children.iter().enumerate() {
                if i > 0 {
                    inner.push(MarkdownRenderedLine::plain(Line::default()));
                }
                render_block(ch, avail.saturating_sub(2).max(8), 0, palette, &mut inner);
            }
            for item in inner {
                let mut spans = vec![Span::styled(format!("{prefix}│ "), bar_style)];
                for s in item.line.spans {
                    let st = s.style.fg(palette.text_secondary.to_ratatui());
                    spans.push(Span::styled(s.content, st));
                }
                let copy_slice = item.copy_slice.map(|mut copy| {
                    copy.start_col += prefix.width() + 2;
                    copy
                });
                out.push(MarkdownRenderedLine {
                    line: Line::from(spans),
                    copy_tag: None,
                    copy_slice,
                });
            }
        }
        Node::List(list) => {
            let start = list.start.unwrap_or(1);
            for (idx, item) in list.children.iter().enumerate() {
                if let Node::ListItem(li) = item {
                    let marker = if let Some(checked) = li.checked {
                        if checked {
                            "[x] ".to_owned()
                        } else {
                            "[ ] ".to_owned()
                        }
                    } else if list.ordered {
                        format!("{}. ", start + idx as u32)
                    } else {
                        "• ".to_owned()
                    };
                    let marker_w = marker.width();
                    let cont_prefix = format!("{prefix}{}", " ".repeat(marker_w));
                    let first_prefix = format!("{prefix}{marker}");
                    let mut rendered_first = false;
                    for child in &li.children {
                        if let Node::Paragraph(p) = child {
                            let base = if li.checked == Some(true) {
                                Style::default().fg(palette.text_secondary.to_ratatui())
                            } else {
                                Style::default().fg(palette.text_primary.to_ratatui())
                            };
                            let mut spans = Vec::new();
                            collect_inline(&p.children, base, palette, &mut spans);
                            let fp = if rendered_first {
                                cont_prefix.as_str()
                            } else {
                                first_prefix.as_str()
                            };
                            for line in wrap_spans(
                                &spans,
                                width.saturating_sub(indent + marker_w).max(8),
                                fp,
                                &cont_prefix,
                            ) {
                                out.push(MarkdownRenderedLine::plain(line));
                            }
                            rendered_first = true;
                        } else {
                            render_block(child, width, indent + marker_w, palette, out);
                            rendered_first = true;
                        }
                    }
                }
            }
        }
        Node::Code(code) => {
            render_code_block(
                &code.value,
                code.lang.as_deref(),
                avail,
                &prefix,
                palette,
                out,
            );
        }
        Node::ThematicBreak(_) => {
            out.push(MarkdownRenderedLine::plain(Line::from(Span::styled(
                format!("{prefix}{}", "─".repeat(avail)),
                Style::default().fg(palette.border_subtle.to_ratatui()),
            ))));
        }
        Node::Table(table) => {
            render_table(table, avail, &prefix, palette, out);
        }
        _ => {
            let text = node.to_string();
            if !text.trim().is_empty() {
                let base = Style::default().fg(palette.text_primary.to_ratatui());
                for line in wrap_plain_text(&text, avail, base) {
                    let mut spans = vec![Span::raw(prefix.clone())];
                    spans.extend(line.spans);
                    out.push(MarkdownRenderedLine::plain(Line::from(spans)));
                }
            }
        }
    }
}

fn render_code_block(
    code: &str,
    lang: Option<&str>,
    avail: usize,
    prefix: &str,
    palette: TuiPalette,
    out: &mut Vec<MarkdownRenderedLine>,
) {
    let box_w = avail.max(16);
    let inner_w = box_w.saturating_sub(4).max(8);
    let border_st = Style::default()
        .fg(palette.border_subtle.to_ratatui())
        .bg(palette.bg_surface.to_ratatui());
    let bg_st = Style::default().bg(palette.bg_surface.to_ratatui());
    let lang_label = lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("text");
    let copy_label = "[Copy]";

    // Top border
    out.push(MarkdownRenderedLine::plain(Line::from(vec![
        Span::raw(prefix.to_owned()),
        Span::styled(
            format!("╭{}╮", "─".repeat(box_w.saturating_sub(2))),
            border_st,
        ),
    ])));

    // Header row: language + [Copy]
    let gap = inner_w
        .saturating_sub(lang_label.width() + copy_label.width())
        .max(1);
    let copy_col_start = (prefix.width() + 2 + lang_label.width() + gap) as u16;
    let copy_col_end = copy_col_start + copy_label.width() as u16;
    let header_line = Line::from(vec![
        Span::raw(prefix.to_owned()),
        Span::styled("│ ", border_st),
        Span::styled(
            lang_label.to_owned(),
            Style::default()
                .fg(palette.text_muted.to_ratatui())
                .bg(palette.bg_surface.to_ratatui()),
        ),
        Span::styled(" ".repeat(gap), bg_st),
        Span::styled(
            copy_label.to_owned(),
            Style::default()
                .fg(palette.text_secondary.to_ratatui())
                .bg(palette.bg_surface.to_ratatui()),
        ),
        Span::styled(" │", border_st),
    ]);
    out.push(MarkdownRenderedLine {
        line: header_line,
        copy_tag: Some((copy_col_start, copy_col_end, code.to_owned())),
        copy_slice: None,
    });

    // Subtle divider under header
    out.push(MarkdownRenderedLine::plain(Line::from(vec![
        Span::raw(prefix.to_owned()),
        Span::styled(
            format!("├{}┤", "─".repeat(box_w.saturating_sub(2))),
            border_st,
        ),
    ])));

    // Highlighted code lines (3-color restrained highlighting per DESIGN.md)
    let raw_lines: Vec<&str> = if code.is_empty() {
        vec![""]
    } else {
        code.lines().collect()
    };
    for raw_line in raw_lines {
        let highlighted = highlight_code_line(raw_line, lang, palette);
        let wrapped = wrap_mapped(&highlighted, inner_w, "", "");
        for (wl, mut copy) in wrapped {
            copy.start_col += prefix.width() + 2;
            let used: usize = wl.spans.iter().map(|s| s.content.width()).sum();
            let pad = inner_w.saturating_sub(used);
            let mut spans = vec![Span::raw(prefix.to_owned()), Span::styled("│ ", border_st)];
            for s in wl.spans {
                spans.push(Span::styled(
                    s.content,
                    s.style.bg(palette.bg_surface.to_ratatui()),
                ));
            }
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), bg_st));
            }
            spans.push(Span::styled(" │", border_st));
            out.push(MarkdownRenderedLine::mapped(Line::from(spans), copy));
        }
    }

    // Bottom border
    out.push(MarkdownRenderedLine::plain(Line::from(vec![
        Span::raw(prefix.to_owned()),
        Span::styled(
            format!("╰{}╯", "─".repeat(box_w.saturating_sub(2))),
            border_st,
        ),
    ])));
}

fn highlight_code_line(line: &str, lang: Option<&str>, palette: TuiPalette) -> Vec<Span<'static>> {
    let normal = Style::default().fg(palette.text_primary.to_ratatui());
    let comment_st = Style::default().fg(palette.text_muted.to_ratatui());
    let kw_st = Style::default().fg(palette.accent_ink.to_ratatui());
    let val_st = Style::default().fg(palette.status_success.to_ratatui());

    let trimmed = line.trim_start();
    if trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with("-- ")
        || trimmed.to_ascii_lowercase().starts_with("rem ")
    {
        return vec![Span::styled(line.to_owned(), comment_st)];
    }

    let is_shell = matches!(
        lang.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        None | Some("")
            | Some(
                "sh" | "bash"
                    | "zsh"
                    | "shell"
                    | "ps"
                    | "ps1"
                    | "pwsh"
                    | "powershell"
                    | "cmd"
                    | "bat"
            )
    );

    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut first_word_seen = false;

    while i < bytes.len() {
        let ch = line[i..].chars().next().unwrap();
        // String literals
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                i += c.len_utf8();
                if c == '\\' && i < bytes.len() {
                    let next = line[i..].chars().next().unwrap();
                    i += next.len_utf8();
                    continue;
                }
                if c == quote {
                    break;
                }
            }
            spans.push(Span::styled(line[start..i].to_owned(), val_st));
            first_word_seen = true;
            continue;
        }
        // Inline comment
        if (ch == '#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()))
            || (ch == '/' && i + 1 < bytes.len() && bytes[i + 1] == b'/')
        {
            spans.push(Span::styled(line[i..].to_owned(), comment_st));
            break;
        }
        // Whitespace
        if ch.is_whitespace() {
            let start = i;
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                if !c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(line[start..i].to_owned(), normal));
            continue;
        }
        // Flag / parameter (e.g. -Force, --all, /h)
        if is_shell
            && first_word_seen
            && (ch == '-'
                || (ch == '/' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic()))
        {
            let start = i;
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(line[start..i].to_owned(), val_st));
            continue;
        }
        // Word token
        let start = i;
        while i < bytes.len() {
            let c = line[i..].chars().next().unwrap();
            if c.is_whitespace() || c == '"' || c == '\'' {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &line[start..i];
        let is_number = tok
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '%' | '_'))
            && tok.chars().any(|c| c.is_ascii_digit());
        let is_keyword = matches!(
            tok,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "match"
                | "if"
                | "else"
                | "for"
                | "while"
                | "return"
                | "async"
                | "await"
                | "const"
                | "function"
                | "import"
                | "export"
                | "true"
                | "false"
                | "null"
                | "None"
                | "Some"
        );
        let style = if (is_shell && !first_word_seen) || is_keyword {
            kw_st
        } else if is_number {
            val_st
        } else {
            normal
        };
        first_word_seen = true;
        spans.push(Span::styled(tok.to_owned(), style));
    }

    if spans.is_empty() {
        spans.push(Span::styled(String::new(), normal));
    }
    spans
}

fn render_table(
    table: &markdown::mdast::Table,
    avail: usize,
    prefix: &str,
    palette: TuiPalette,
    out: &mut Vec<MarkdownRenderedLine>,
) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut col_count = 0usize;
    for row_node in &table.children {
        if let Node::TableRow(tr) = row_node {
            let cells: Vec<String> = tr
                .children
                .iter()
                .map(|c| extract_plain_text(c).trim().to_owned())
                .collect();
            col_count = col_count.max(cells.len());
            rows.push(cells);
        }
    }
    if rows.is_empty() || col_count == 0 {
        return;
    }

    let gap = 2usize;
    let total_gaps = gap * col_count.saturating_sub(1);
    if avail < total_gaps.saturating_add(col_count.saturating_mul(4)) {
        let Some((headings, body)) = rows.split_first() else {
            return;
        };
        for row in body {
            for (column, value) in row.iter().enumerate() {
                let title = headings.get(column).map_or("", String::as_str);
                let text = format!("{title}：{value}");
                for line in wrap_plain_text(&text, avail, Style::default()) {
                    let mut spans = vec![Span::raw(prefix.to_owned())];
                    spans.extend(line.spans);
                    out.push(MarkdownRenderedLine::plain(Line::from(spans)));
                }
            }
        }
        return;
    }
    let usable = avail - total_gaps;
    let mut widths = vec![4usize; col_count];
    for r in &rows {
        for (ci, cell) in r.iter().enumerate() {
            widths[ci] = widths[ci].max(cell.width());
        }
    }
    let sum_w: usize = widths.iter().sum();
    if sum_w > usable {
        let spare = usable - col_count * 4;
        let desired = sum_w - col_count * 4;
        for width in &mut widths {
            *width = 4 + (*width - 4).saturating_mul(spare) / desired;
        }
    }
    let line_w: usize = widths.iter().sum::<usize>() + total_gaps;
    let rule_st = Style::default().fg(palette.border_subtle.to_ratatui());

    for (ri, r) in rows.iter().enumerate() {
        let cell_st = if ri == 0 {
            Style::default()
                .fg(palette.text_secondary.to_ratatui())
                .bg(palette.bg_surface.to_ratatui())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.text_primary.to_ratatui())
        };
        let mut spans = vec![Span::raw(prefix.to_owned())];
        for (ci, &cw) in widths.iter().enumerate() {
            if ci > 0 {
                spans.push(Span::styled("  ", cell_st));
            }
            let raw = r.get(ci).map(String::as_str).unwrap_or("");
            let cut = crate::branding::truncate_to_width_ellipsis(raw, cw);
            let pad = cw.saturating_sub(cut.width());
            spans.push(Span::styled(format!("{cut}{}", " ".repeat(pad)), cell_st));
        }
        out.push(MarkdownRenderedLine::plain(Line::from(spans)));
        if ri + 1 < rows.len() {
            out.push(MarkdownRenderedLine::plain(Line::from(vec![
                Span::raw(prefix.to_owned()),
                Span::styled("─".repeat(line_w.min(avail)), rule_st),
            ])));
        }
    }
}

fn extract_plain_text(node: &Node) -> String {
    match node {
        Node::Text(t) => t.value.clone(),
        Node::InlineCode(c) => c.value.clone(),
        Node::Break(_) => " ".to_owned(),
        _ => {
            let mut s = String::new();
            if let Some(children) = node.children() {
                for ch in children {
                    s.push_str(&extract_plain_text(ch));
                }
            }
            s
        }
    }
}

fn collect_inline(
    children: &[Node],
    base: Style,
    palette: TuiPalette,
    out: &mut Vec<Span<'static>>,
) {
    for node in children {
        match node {
            Node::Text(t) => out.push(Span::styled(t.value.clone(), base)),
            Node::InlineCode(c) => {
                let st = Style::default()
                    .fg(palette.accent_ink.to_ratatui())
                    .bg(palette.bg_surface.to_ratatui());
                out.push(Span::styled(format!(" {} ", c.value), st));
            }
            Node::Strong(s) => {
                collect_inline(&s.children, base.add_modifier(Modifier::BOLD), palette, out);
            }
            Node::Emphasis(e) => {
                collect_inline(
                    &e.children,
                    base.add_modifier(Modifier::ITALIC),
                    palette,
                    out,
                );
            }
            Node::Delete(d) => {
                collect_inline(
                    &d.children,
                    base.fg(palette.text_secondary.to_ratatui())
                        .add_modifier(Modifier::CROSSED_OUT),
                    palette,
                    out,
                );
            }
            Node::Link(l) => {
                let st = base
                    .fg(palette.accent_ink.to_ratatui())
                    .add_modifier(Modifier::UNDERLINED);
                collect_inline(&l.children, st, palette, out);
                out.push(Span::styled(format!(" ({})", l.url), st));
            }
            Node::Break(_) => out.push(Span::styled("\n", base)),
            _ => {
                if let Some(sub) = node.children() {
                    collect_inline(sub, base, palette, out);
                }
            }
        }
    }
}

pub fn wrap_plain_text(text: &str, max_width: usize, style: Style) -> Vec<Line<'static>> {
    let spans = vec![Span::styled(text.to_owned(), style)];
    wrap_spans(&spans, max_width, "", "")
}

/// Wraps styled spans strictly by Unicode cell width (1 for ASCII, 2 for CJK/wide),
/// never overflowing `max_width` and never splitting a wide character.
pub fn wrap_spans(
    spans: &[Span<'static>],
    max_width: usize,
    first_prefix: &str,
    cont_prefix: &str,
) -> Vec<Line<'static>> {
    wrap_mapped(spans, max_width, first_prefix, cont_prefix)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

pub(crate) fn wrap_mapped(
    spans: &[Span<'static>],
    max_width: usize,
    first_prefix: &str,
    cont_prefix: &str,
) -> Vec<(Line<'static>, CopySlice)> {
    let limit = max_width.max(4);
    let mut lines = Vec::new();
    let mut cur = Vec::<Span<'static>>::new();
    let mut cur_w = 0usize;

    let push_prefix = |cur: &mut Vec<Span<'static>>, is_first: bool| {
        let p = if is_first { first_prefix } else { cont_prefix };
        if !p.is_empty() {
            cur.push(Span::raw(p.to_owned()));
        }
    };
    push_prefix(&mut cur, true);

    let mut copy = CopySlice {
        text: String::new(),
        start_col: first_prefix.width(),
        soft_continuation: false,
    };
    let flush = |lines: &mut Vec<(Line<'static>, CopySlice)>,
                 cur: &mut Vec<Span<'static>>,
                 cur_w: &mut usize,
                 copy: &mut CopySlice,
                 soft_continuation: bool| {
        let next = CopySlice {
            text: String::new(),
            start_col: cont_prefix.width(),
            soft_continuation,
        };
        lines.push((
            Line::from(std::mem::take(cur)),
            std::mem::replace(copy, next),
        ));
        *cur_w = 0;
        push_prefix(cur, false);
    };

    for span in spans {
        for glyph in span.content.graphemes(true) {
            if glyph == "\n" || glyph == "\r\n" {
                flush(&mut lines, &mut cur, &mut cur_w, &mut copy, false);
                continue;
            }
            let cw = glyph.width();
            if cw > 0 && cur_w + cw > limit && cur_w > 0 {
                flush(&mut lines, &mut cur, &mut cur_w, &mut copy, true);
            }
            if let Some(last) = cur.last_mut()
                && last.style == span.style
            {
                last.content.to_mut().push_str(glyph);
            } else {
                cur.push(Span::styled(glyph.to_owned(), span.style));
            }
            copy.text.push_str(glyph);
            cur_w += cw;
        }
    }

    if !cur.is_empty() || lines.is_empty() {
        lines.push((Line::from(cur), copy));
    }
    lines
}

/// Helper for converting `Rgb` to `ratatui::style::Color` in external modules.
pub fn rgb_style(fg: Rgb) -> Style {
    Style::default().fg(fg.to_ratatui())
}
