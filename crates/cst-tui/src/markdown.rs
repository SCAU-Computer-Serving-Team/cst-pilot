use markdown::mdast::Node;
use markdown::{Constructs, ParseOptions};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr;

use crate::branding::truncate_to_width_ellipsis;
use crate::theme::{Rgb, TuiPalette};

#[derive(Debug, Clone)]
pub struct CopySlice {
    pub text: String,
    pub start_col: usize,
    pub soft_continuation: bool,
    pub hidden_trailing_spaces: String,
}

/// Output line from Markdown layout, carrying optional `[Copy]` hit bounds and visual row hints.
#[derive(Debug, Clone)]
pub struct MarkdownRenderedLine {
    pub line: Line<'static>,
    pub copy_tag: Option<(u16, u16, String)>,
    pub copy_slice: Option<CopySlice>,
    pub heading_level: Option<u8>,
    pub quote_rail_col: Option<u16>,
}

impl MarkdownRenderedLine {
    pub fn plain(line: Line<'static>) -> Self {
        Self {
            line,
            copy_tag: None,
            copy_slice: None,
            heading_level: None,
            quote_rail_col: None,
        }
    }

    fn mapped(line: Line<'static>, copy_slice: CopySlice) -> Self {
        Self {
            line,
            copy_tag: None,
            copy_slice: Some(copy_slice),
            heading_level: None,
            quote_rail_col: None,
        }
    }
}

/// Renders GFM Markdown into wrapped Ratatui lines aligned with `pi-tui` aesthetics and CJK rules.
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
            let h_style = match h.depth {
                1..=5 => Style::default()
                    .fg(palette.accent_ink.to_ratatui())
                    .add_modifier(Modifier::BOLD),
                _ => Style::default()
                    .fg(palette.text_secondary.to_ratatui())
                    .add_modifier(Modifier::BOLD),
            };
            collect_inline(&h.children, h_style, palette, &mut spans);
            let wrap_avail = match h.depth {
                1 => ((avail * 2) / 3).max(8),
                2 => ((avail * 4) / 5).max(8),
                3 => ((avail * 8) / 9).max(8),
                _ => avail,
            };
            for (line, copy) in wrap_mapped(&spans, wrap_avail, &prefix, &prefix) {
                let mut ml = MarkdownRenderedLine::mapped(line, copy);
                ml.heading_level = Some(h.depth.clamp(1, 6));
                out.push(ml);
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
            let mut inner = Vec::new();
            for (i, ch) in bq.children.iter().enumerate() {
                if i > 0 {
                    inner.push(MarkdownRenderedLine::plain(Line::default()));
                }
                render_block(ch, avail.saturating_sub(2).max(8), 0, palette, &mut inner);
            }
            let rail_col = indent as u16;
            for item in inner {
                let mut spans = vec![Span::raw(format!("{prefix}  "))];
                for s in item.line.spans {
                    let st = s
                        .style
                        .fg(palette.text_secondary.to_ratatui())
                        .add_modifier(Modifier::ITALIC);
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
                    heading_level: None,
                    quote_rail_col: Some(rail_col),
                });
            }
        }
        Node::List(list) => {
            let start = list.start.unwrap_or(1);
            for (idx, item) in list.children.iter().enumerate() {
                if let Node::ListItem(li) = item {
                    let (marker, marker_fg) = if let Some(checked) = li.checked {
                        if checked {
                            ("- [x] ".to_owned(), palette.status_success)
                        } else {
                            ("- [ ] ".to_owned(), palette.accent_ink)
                        }
                    } else if list.ordered {
                        (format!("{}. ", start + idx as u32), palette.accent_ink)
                    } else {
                        ("- ".to_owned(), palette.accent_ink)
                    };
                    let marker_w = marker.width();
                    let child_indent = indent + marker_w.max(4);
                    let cont_prefix = format!("{prefix}{}", " ".repeat(marker_w));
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
                            let first_span = if rendered_first {
                                None
                            } else {
                                Some(Span::styled(
                                    marker.clone(),
                                    Style::default().fg(marker_fg.to_ratatui()),
                                ))
                            };
                            for (line, copy) in wrap_mapped_with_styled_prefix(
                                &spans,
                                width.saturating_sub(indent + marker_w).max(8),
                                &prefix,
                                first_span,
                                &cont_prefix,
                            ) {
                                out.push(MarkdownRenderedLine::mapped(line, copy));
                            }
                            rendered_first = true;
                        } else {
                            render_block(child, width, child_indent, palette, out);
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
    let muted = Style::default().fg(palette.text_muted.to_ratatui());
    let copy_st = muted;
    let lang_label = lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("text");
    let fence_head = format!("```{lang_label}");
    let copy_label = "[Copy]";

    let gap = avail
        .saturating_sub(fence_head.width() + copy_label.width())
        .max(1);
    let copy_col_start = (prefix.width() + fence_head.width() + gap) as u16;
    let copy_col_end = copy_col_start + copy_label.width() as u16;
    let header_line = Line::from(vec![
        Span::raw(prefix.to_owned()),
        Span::styled(fence_head, muted),
        Span::raw(" ".repeat(gap)),
        Span::styled(copy_label.to_owned(), copy_st),
    ]);
    out.push(MarkdownRenderedLine {
        line: header_line,
        copy_tag: Some((copy_col_start, copy_col_end, code.to_owned())),
        copy_slice: None,
        heading_level: None,
        quote_rail_col: None,
    });

    let code_indent = format!("{prefix}  ");
    let code_avail = avail.saturating_sub(2).max(8);
    let raw_lines: Vec<&str> = if code.is_empty() {
        vec![""]
    } else {
        code.lines().collect()
    };
    for raw_line in raw_lines {
        let highlighted = highlight_code_line(raw_line, lang, palette);
        for (wl, copy) in wrap_mapped(&highlighted, code_avail, &code_indent, &code_indent) {
            out.push(MarkdownRenderedLine::mapped(wl, copy));
        }
    }

    out.push(MarkdownRenderedLine::plain(Line::from(vec![
        Span::raw(prefix.to_owned()),
        Span::styled("```".to_owned(), muted),
    ])));
}

fn highlight_code_line(line: &str, lang: Option<&str>, palette: TuiPalette) -> Vec<Span<'static>> {
    let normal = Style::default().fg(palette.text_primary.to_ratatui());
    let flag_st = Style::default().fg(palette.text_secondary.to_ratatui());
    let comment_st = Style::default().fg(palette.text_muted.to_ratatui());
    let kw_st = Style::default().fg(palette.accent_ink.to_ratatui());
    let pipe_st = Style::default().fg(palette.status_warning.to_ratatui());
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
    let mut expect_command = is_shell;
    let mut after_slash_switch = false;

    while i < bytes.len() {
        let ch = line[i..].chars().next().unwrap();
        // Pipe & logical OR operators (`|`, `||`) highlighted in `$status-warning`
        if ch == '|' {
            let start = i;
            i += 1;
            if i < bytes.len() && bytes[i] == b'|' {
                i += 1;
            }
            spans.push(Span::styled(line[start..i].to_owned(), pipe_st));
            expect_command = is_shell;
            after_slash_switch = false;
            continue;
        }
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
            expect_command = false;
            after_slash_switch = false;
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
        // Hyphen flag (`-Recurse`, `-Desc`, `--all-targets`) rendered in `$text-secondary`
        if is_shell && !expect_command && ch == '-' {
            let start = i;
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                if c.is_whitespace() || c == '|' {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(line[start..i].to_owned(), flag_st));
            after_slash_switch = false;
            continue;
        }
        // Slash switch (`/h`, `/f`) rendered in `$status-success` (matches `tF0uV`)
        if is_shell
            && !expect_command
            && ch == '/'
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_alphabetic()
        {
            let start = i;
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                if c.is_whitespace() || c == '|' {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(line[start..i].to_owned(), val_st));
            after_slash_switch = true;
            continue;
        }
        // Word token
        let start = i;
        while i < bytes.len() {
            let c = line[i..].chars().next().unwrap();
            if c.is_whitespace() || matches!(c, '"' | '\'' | '|') {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &line[start..i];
        let is_number = tok
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '%' | '_'))
            && tok.chars().any(|c| c.is_ascii_digit());
        let is_path = is_shell
            && !expect_command
            && (tok.contains(":\\")
                || tok.contains(":/")
                || tok.starts_with("./")
                || tok.starts_with("../")
                || tok.starts_with(".\\")
                || tok.starts_with("..\\"));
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
        let style = if expect_command || is_keyword {
            kw_st
        } else if is_number || is_path || (after_slash_switch && matches!(tok, "on" | "off")) {
            val_st
        } else {
            normal
        };
        expect_command = matches!(tok, ";" | "&&" | "||");
        after_slash_switch = false;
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

    // Full box-drawn borders require: `│` + (` ` + cell(>=4) + ` `) * cols + (cols - 1) * `│` + `│`
    let overhead = col_count * 3 + 1;
    if avail < overhead.saturating_add(col_count.saturating_mul(4)) {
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

    let usable = avail - overhead;
    let mut widths = vec![4usize; col_count];
    for r in &rows {
        for (ci, cell) in r.iter().enumerate() {
            widths[ci] = widths[ci].max(cell.width());
        }
    }
    let sum_w: usize = widths.iter().sum();
    if sum_w > usable {
        let spare = usable.saturating_sub(col_count * 4);
        let desired = sum_w.saturating_sub(col_count * 4).max(1);
        for width in &mut widths {
            *width = 4 + (*width - 4).saturating_mul(spare) / desired;
        }
        let assigned: usize = widths.iter().sum();
        if usable > assigned
            && let Some(last) = widths.last_mut()
        {
            *last += usable - assigned;
        }
    } else if sum_w < usable
        && let Some(last) = widths.last_mut()
    {
        *last += usable - sum_w;
    }

    let border_st = Style::default().fg(palette.text_primary.to_ratatui());
    let draw_rule = |left: &str, mid: &str, right: &str| {
        let mut s = String::from(left);
        for (ci, &cw) in widths.iter().enumerate() {
            if ci > 0 {
                s.push_str(mid);
            }
            s.push_str(&"─".repeat(cw + 2));
        }
        s.push_str(right);
        MarkdownRenderedLine::plain(Line::from(vec![
            Span::raw(prefix.to_owned()),
            Span::styled(s, border_st),
        ]))
    };

    out.push(draw_rule("┌", "┬", "┐"));
    for (ri, r) in rows.iter().enumerate() {
        let cell_st = if ri == 0 {
            Style::default()
                .fg(palette.text_primary.to_ratatui())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.text_primary.to_ratatui())
        };

        let mut wrapped_cols: Vec<Vec<String>> = Vec::with_capacity(col_count);
        let mut max_sublines = 1usize;
        for (ci, &cw) in widths.iter().enumerate() {
            let raw = r.get(ci).map(String::as_str).unwrap_or("");
            let lines: Vec<String> = wrap_plain_text(raw, cw, cell_st)
                .into_iter()
                .map(|l| truncate_to_width_ellipsis(&l.to_string(), cw))
                .collect();
            let lines = if lines.is_empty() {
                vec![String::new()]
            } else {
                lines
            };
            max_sublines = max_sublines.max(lines.len());
            wrapped_cols.push(lines);
        }

        for sub in 0..max_sublines {
            let mut spans = vec![Span::raw(prefix.to_owned()), Span::styled("│", border_st)];
            for (ci, &cw) in widths.iter().enumerate() {
                let txt = wrapped_cols[ci].get(sub).map(String::as_str).unwrap_or("");
                let pad = cw.saturating_sub(txt.width());
                spans.push(Span::styled(format!(" {txt}{} ", " ".repeat(pad)), cell_st));
                spans.push(Span::styled("│", border_st));
            }
            out.push(MarkdownRenderedLine::plain(Line::from(spans)));
        }

        if ri + 1 < rows.len() {
            out.push(draw_rule("├", "┼", "┤"));
        }
    }
    out.push(draw_rule("└", "┴", "┘"));
    out.push(MarkdownRenderedLine::plain(Line::default()));
}

fn extract_plain_text(node: &Node) -> String {
    match node {
        Node::Text(t) => t.value.replace("\\|", "|"),
        Node::InlineCode(c) => c.value.replace("\\|", "|"),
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
            Node::Text(t) => push_cjk_aware_text(&t.value, base, palette, out),
            Node::InlineCode(c) => {
                let st = base.fg(palette.status_success.to_ratatui());
                out.push(Span::styled(c.value.clone(), st));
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
                let link_st = base
                    .fg(palette.accent_ink.to_ratatui())
                    .add_modifier(Modifier::UNDERLINED);
                let label_text: String = l.children.iter().map(extract_plain_text).collect();
                if label_text.trim() == l.url.trim() {
                    collect_inline(&l.children, link_st, palette, out);
                } else {
                    collect_inline(&l.children, link_st, palette, out);
                    let url_st = Style::default().fg(palette.text_muted.to_ratatui());
                    out.push(Span::styled(format!(" ({})", l.url), url_st));
                }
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

/// Splits residual CJK-flanked `**bold**` markers and bare `http(s)://` URLs cleanly before CJK punctuation.
fn push_cjk_aware_text(text: &str, base: Style, palette: TuiPalette, out: &mut Vec<Span<'static>>) {
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(start) = rest.find("**")
            && let Some(end_rel) = rest[start + 2..].find("**")
            && end_rel > 0
        {
            if start > 0 {
                push_bare_urls(&rest[..start], base, palette, out);
            }
            let inner = &rest[start + 2..start + 2 + end_rel];
            push_bare_urls(inner, base.add_modifier(Modifier::BOLD), palette, out);
            rest = &rest[start + 2 + end_rel + 2..];
            continue;
        }
        push_bare_urls(rest, base, palette, out);
        break;
    }
}

fn push_bare_urls(text: &str, base: Style, palette: TuiPalette, out: &mut Vec<Span<'static>>) {
    let mut rest = text;
    while !rest.is_empty() {
        let http_pos = rest
            .find("http://")
            .into_iter()
            .chain(rest.find("https://"))
            .min();
        let Some(start) = http_pos else {
            out.push(Span::styled(rest.to_owned(), base));
            break;
        };
        if start > 0 {
            out.push(Span::styled(rest[..start].to_owned(), base));
        }
        let after = &rest[start..];
        let mut end = after.len();
        for (idx, ch) in after.char_indices() {
            if ch.is_whitespace() || is_cjk_or_bracket_boundary(ch) {
                end = idx;
                break;
            }
        }
        let url_str = &after[..end];
        let link_st = base
            .fg(palette.accent_ink.to_ratatui())
            .add_modifier(Modifier::UNDERLINED);
        out.push(Span::styled(url_str.to_owned(), link_st));
        rest = &after[end..];
    }
}

fn is_cjk_or_bracket_boundary(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '】'
            | '》'
            | '」'
            | '（'
            | '【'
            | '《'
            | '「'
            | ')'
            | ']'
            | '>'
    ) || ('\u{3400}'..='\u{9FFF}').contains(&ch)
}

pub fn wrap_plain_text(text: &str, max_width: usize, style: Style) -> Vec<Line<'static>> {
    let spans = vec![Span::styled(text.to_owned(), style)];
    wrap_spans(&spans, max_width, "", "")
}

/// Wraps styled spans strictly by Unicode cell width with CJK kinsoku and non-breaking tokens.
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
    let first_span = (!first_prefix.is_empty()).then(|| Span::raw(first_prefix.to_owned()));
    wrap_mapped_with_styled_prefix(spans, max_width, "", first_span, cont_prefix)
}

fn wrap_mapped_with_styled_prefix(
    spans: &[Span<'static>],
    max_width: usize,
    outer_prefix: &str,
    first_prefix_span: Option<Span<'static>>,
    cont_prefix: &str,
) -> Vec<(Line<'static>, CopySlice)> {
    let limit = max_width.max(4);
    let tokens = tokenize_spans(spans);
    let mut lines = Vec::new();
    let mut cur = Vec::<Span<'static>>::new();
    let mut cur_w = 0usize;
    let first_prefix_w =
        outer_prefix.width() + first_prefix_span.as_ref().map_or(0, |s| s.content.width());

    if !outer_prefix.is_empty() {
        cur.push(Span::raw(outer_prefix.to_owned()));
    }
    if let Some(p) = first_prefix_span {
        cur.push(p);
    }

    let mut copy = CopySlice {
        text: String::new(),
        start_col: first_prefix_w,
        soft_continuation: false,
        hidden_trailing_spaces: String::new(),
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
            hidden_trailing_spaces: String::new(),
        };
        lines.push((
            Line::from(std::mem::take(cur)),
            std::mem::replace(copy, next),
        ));
        *cur_w = 0;
        if !cont_prefix.is_empty() {
            cur.push(Span::raw(cont_prefix.to_owned()));
        }
    };

    for (tok, style) in tokens {
        if tok == "\n" || tok == "\r\n" {
            flush(&mut lines, &mut cur, &mut cur_w, &mut copy, false);
            continue;
        }
        let tw = tok.width();
        if tw <= limit && cur_w + tw <= limit {
            push_token(&mut cur, &tok, style);
            copy.text.push_str(&tok);
            cur_w += tw;
            continue;
        }

        // Token fits whole on the next line: wrap cleanly without splitting English words/flags
        if tw <= limit && cur_w > 0 {
            if is_kinsoku_no_start(&tok) {
                if let Some((pulled, pulled_style, pulled_w)) =
                    pop_kinsoku_carry(&mut cur, &mut copy, cur_w, limit.saturating_sub(tw))
                {
                    cur_w = cur_w.saturating_sub(pulled_w);
                    flush(&mut lines, &mut cur, &mut cur_w, &mut copy, true);
                    push_token(&mut cur, &pulled, pulled_style);
                    copy.text.push_str(&pulled);
                    cur_w += pulled_w;
                } else {
                    flush(&mut lines, &mut cur, &mut cur_w, &mut copy, true);
                }
            } else {
                let mut carried = None;
                if let Some((prev, prev_st, prev_w)) = pop_if_opening_punct(&mut cur, &mut copy) {
                    cur_w = cur_w.saturating_sub(prev_w);
                    carried = Some((prev, prev_st, prev_w));
                }
                flush(&mut lines, &mut cur, &mut cur_w, &mut copy, true);
                if let Some((prev, prev_st, prev_w)) = carried {
                    push_token(&mut cur, &prev, prev_st);
                    copy.text.push_str(&prev);
                    cur_w += prev_w;
                }
            }
            if !is_pure_ascii_spaces(&tok) || cur_w > 0 {
                push_token(&mut cur, &tok, style);
                copy.text.push_str(&tok);
                cur_w += tw;
            } else if let Some((_, previous_copy)) = lines.last_mut() {
                previous_copy.hidden_trailing_spaces.push_str(&tok);
            }
            continue;
        }

        // Single token wider than `limit` (long path / URL): break cleanly per grapheme
        for glyph in tok.graphemes(true) {
            let cw = glyph.width();
            if cw > 0 && cur_w + cw > limit && cur_w > 0 {
                flush(&mut lines, &mut cur, &mut cur_w, &mut copy, true);
            }
            push_token(&mut cur, glyph, style);
            copy.text.push_str(glyph);
            cur_w += cw;
        }
    }

    if !cur.is_empty() || lines.is_empty() {
        lines.push((Line::from(cur), copy));
    }
    lines
}

fn push_token(cur: &mut Vec<Span<'static>>, tok: &str, style: Style) {
    if let Some(last) = cur.last_mut()
        && last.style == style
    {
        last.content.to_mut().push_str(tok);
    } else {
        cur.push(Span::styled(tok.to_owned(), style));
    }
}

fn is_pure_ascii_spaces(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b == b' ')
}

fn is_kinsoku_no_start(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    chars.next().is_none()
        && matches!(
            ch,
            '。' | '，'
                | '、'
                | '：'
                | '；'
                | '！'
                | '？'
                | '）'
                | '》'
                | '」'
                | '】'
                | '.'
                | ','
                | ':'
                | ';'
                | '!'
                | '?'
                | ')'
                | ']'
                | '}'
                | '%'
        )
}

fn is_kinsoku_no_end(ch: char) -> bool {
    matches!(ch, '（' | '《' | '「' | '【' | '(' | '[' | '{')
}

fn pop_if_opening_punct(
    cur: &mut Vec<Span<'static>>,
    copy: &mut CopySlice,
) -> Option<(String, Style, usize)> {
    let last_span = cur.last()?;
    let last_g = last_span.content.graphemes(true).next_back()?;
    let mut chars = last_g.chars();
    let ch = chars.next()?;
    if chars.next().is_some() || !is_kinsoku_no_end(ch) {
        return None;
    }
    pop_last_grapheme(cur, copy)
}

fn pop_kinsoku_carry(
    cur: &mut Vec<Span<'static>>,
    copy: &mut CopySlice,
    cur_w: usize,
    max_pull_w: usize,
) -> Option<(String, Style, usize)> {
    if max_pull_w == 0 {
        return None;
    }
    let last_span = cur.last()?;
    let last_ch = last_span.content.chars().next_back()?;
    if is_word_token_char(last_ch) {
        let content = last_span.content.as_ref();
        let mut cut = content.len();
        for (idx, ch) in content.char_indices().rev() {
            if is_word_token_char(ch) {
                cut = idx;
            } else {
                break;
            }
        }
        // Also pull an immediately preceding opening bracket (e.g. `(HKLM)`) if it fits cleanly.
        if cut > 0
            && let Some((open_idx, open_ch)) = content[..cut].char_indices().next_back()
            && is_kinsoku_no_end(open_ch)
        {
            let with_open = &content[open_idx..];
            let with_open_w = with_open.width();
            if with_open_w <= max_pull_w && with_open_w < cur_w {
                cut = open_idx;
            }
        }
        let pulled = content[cut..].to_owned();
        let pulled_w = pulled.width();
        if pulled.is_empty()
            || pulled_w > max_pull_w
            || pulled_w >= cur_w
            || copy.text.len() < pulled.len()
            || !copy.text.ends_with(&pulled)
        {
            return None;
        }
        let last_mut = cur.last_mut()?;
        let st = last_mut.style;
        last_mut.content.to_mut().truncate(cut);
        if last_mut.content.is_empty() {
            cur.pop();
        }
        let copy_len = copy.text.len() - pulled.len();
        copy.text.truncate(copy_len);
        return Some((pulled, st, pulled_w));
    }

    let last_g = last_span.content.graphemes(true).next_back()?;
    let gw = last_g.width();
    if gw > max_pull_w || gw >= cur_w {
        return None;
    }
    pop_last_grapheme(cur, copy)
}

fn pop_last_grapheme(
    cur: &mut Vec<Span<'static>>,
    copy: &mut CopySlice,
) -> Option<(String, Style, usize)> {
    let last_idx = cur.len().checked_sub(1)?;
    let last_span = &mut cur[last_idx];
    let g = last_span.content.graphemes(true).next_back()?.to_owned();
    let w = g.width();
    if copy.text.len() < g.len() || !copy.text.ends_with(&g) {
        return None;
    }
    let st = last_span.style;
    let new_len = last_span.content.len() - g.len();
    last_span.content.to_mut().truncate(new_len);
    if last_span.content.is_empty() {
        cur.pop();
    }
    let copy_len = copy.text.len() - g.len();
    copy.text.truncate(copy_len);
    Some((g, st, w))
}

fn tokenize_spans(spans: &[Span<'static>]) -> Vec<(String, Style)> {
    let mut out = Vec::new();
    for span in spans {
        let mut rest = span.content.as_ref();
        while !rest.is_empty() {
            if rest.starts_with("\r\n") {
                out.push(("\n".to_owned(), span.style));
                rest = &rest[2..];
                continue;
            }
            if rest.starts_with('\n') {
                out.push(("\n".to_owned(), span.style));
                rest = &rest[1..];
                continue;
            }
            if rest.starts_with(' ') {
                let len = rest.bytes().take_while(|&b| b == b' ').count();
                out.push((rest[..len].to_owned(), span.style));
                rest = &rest[len..];
                continue;
            }
            let first = rest.chars().next().unwrap();
            if is_word_token_char(first) {
                let mut byte_len = 0usize;
                for (idx, ch) in rest.char_indices() {
                    if !is_word_token_char(ch) {
                        byte_len = idx;
                        break;
                    }
                    byte_len = idx + ch.len_utf8();
                }
                let word = &rest[..byte_len];
                // Keep hyphens attached inside `--flag` / `native-mft` unless followed by space;
                // break after explicit `/` or `\` separators for long paths while keeping segments atomic.
                split_path_keeping_hyphens(word, span.style, &mut out);
                rest = &rest[byte_len..];
                continue;
            }
            let glen = rest
                .graphemes(true)
                .next()
                .map_or(first.len_utf8(), str::len);
            out.push((rest[..glen].to_owned(), span.style));
            rest = &rest[glen..];
        }
    }
    out
}

fn is_word_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '\\' | ':' | '@' | '~' | '=')
}

fn split_path_keeping_hyphens(word: &str, style: Style, out: &mut Vec<(String, Style)>) {
    let mut start = 0usize;
    for (idx, ch) in word.char_indices() {
        if matches!(ch, '/' | '\\') && idx > start {
            out.push((word[start..=idx].to_owned(), style));
            start = idx + ch.len_utf8();
        }
    }
    if start < word.len() {
        out.push((word[start..].to_owned(), style));
    }
}

/// Helper for converting `Rgb` to `ratatui::style::Color` in external modules.
pub fn rgb_style(fg: Rgb) -> Style {
    Style::default().fg(fg.to_ratatui())
}
