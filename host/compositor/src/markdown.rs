//! Card body markdown: bold, italics, inline code, lists, headings and code blocks, parsed
//! with pulldown-cmark and laid out on a monospace grid. Anything else degrades to plain text.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<Span>),
    Heading(Vec<Span>),
    /// `marker` is "•" or "1.".
    ListItem { depth: usize, marker: String, spans: Vec<Span> },
    CodeBlock(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

/// One laid-out line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub indent_cols: usize,
    pub runs: Vec<Run>,
    /// Part of a fenced code block (drawn on a darker background).
    pub code_block: bool,
}

impl Line {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }

    pub fn cols(&self) -> usize {
        self.indent_cols + self.runs.iter().map(|r| r.text.chars().count()).sum::<usize>()
    }
}

pub fn parse(md: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut style = Style::default();
    let (mut bold, mut italic) = (0u32, 0u32);
    let mut spans: Vec<Span> = Vec::new();
    // list stack: Some(next number) for ordered
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item_marker: Option<(usize, String)> = None;
    let mut in_heading = false;
    let mut code_lines: Option<Vec<String>> = None;
    let mut code_buf = String::new();

    let flush = |spans: &mut Vec<Span>, blocks: &mut Vec<Block>, item: &mut Option<(usize, String)>, heading: bool| {
        if spans.is_empty() {
            return;
        }
        let s = std::mem::take(spans);
        if let Some((depth, marker)) = item.take() {
            blocks.push(Block::ListItem { depth, marker, spans: s });
        } else if heading {
            blocks.push(Block::Heading(s));
        } else {
            blocks.push(Block::Paragraph(s));
        }
    };

    for ev in Parser::new_ext(md, Options::empty()) {
        match ev {
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
            Event::Start(Tag::Heading { .. }) => in_heading = true,
            Event::End(TagEnd::Heading(_)) => {
                flush(&mut spans, &mut blocks, &mut item_marker, true);
                in_heading = false;
            }
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => flush(&mut spans, &mut blocks, &mut item_marker, false),
            Event::Start(Tag::List(start)) => {
                // tight list items have no paragraph: text before a nested list belongs to its item
                flush(&mut spans, &mut blocks, &mut item_marker, false);
                lists.push(start)
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                let depth = lists.len().saturating_sub(1);
                let marker = match lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}.");
                        *n += 1;
                        m
                    }
                    _ => "•".to_string(),
                };
                item_marker = Some((depth, marker));
            }
            Event::End(TagEnd::Item) => flush(&mut spans, &mut blocks, &mut item_marker, false),
            Event::Start(Tag::CodeBlock(kind)) => {
                let _ = matches!(kind, CodeBlockKind::Fenced(_));
                flush(&mut spans, &mut blocks, &mut item_marker, false);
                code_lines = Some(Vec::new());
                code_buf.clear();
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(mut lines) = code_lines.take() {
                    if !code_buf.is_empty() {
                        lines.push(std::mem::take(&mut code_buf));
                    }
                    blocks.push(Block::CodeBlock(lines));
                }
            }
            Event::Code(t) => spans.push(Span { text: t.to_string(), style: Style { bold: bold > 0 || in_heading, italic: italic > 0, code: true } }),
            Event::Text(t) => {
                if code_lines.is_some() {
                    for ch in t.chars() {
                        if ch == '\n' {
                            code_lines.as_mut().unwrap().push(std::mem::take(&mut code_buf));
                        } else {
                            code_buf.push(ch);
                        }
                    }
                } else {
                    style.bold = bold > 0 || in_heading;
                    style.italic = italic > 0;
                    style.code = false;
                    spans.push(Span { text: t.to_string(), style: style.clone() });
                }
            }
            Event::SoftBreak => spans.push(Span { text: " ".into(), style: Style::default() }),
            Event::HardBreak => spans.push(Span { text: "\n".into(), style: Style::default() }),
            Event::Rule => {}
            // html, links, images, tables, ...: keep any text they contain, drop the markup
            _ => {}
        }
    }
    flush(&mut spans, &mut blocks, &mut item_marker, false);
    blocks
}

/// Wrap blocks onto a grid `cols` columns wide.
pub fn layout(blocks: &[Block], cols: usize) -> Vec<Line> {
    let cols = cols.max(8);
    let mut out: Vec<Line> = Vec::new();
    let mut prev_was_list = false;
    for (bi, b) in blocks.iter().enumerate() {
        let is_list = matches!(b, Block::ListItem { .. });
        if bi > 0 && !(is_list && prev_was_list) {
            out.push(Line::default()); // blank line between blocks, none between list items
        }
        prev_was_list = is_list;
        match b {
            Block::Paragraph(s) | Block::Heading(s) => wrap(s, cols, 0, 0, None, &mut out),
            Block::ListItem { depth, marker, spans } => {
                let indent = depth * 2;
                let mw = marker.chars().count() + 1;
                wrap(spans, cols, indent, indent + mw, Some(marker.clone()), &mut out);
            }
            Block::CodeBlock(lines) => {
                for l in lines {
                    // code is never reflowed: long lines are cut at the grid width
                    let mut chars: Vec<char> = l.chars().collect();
                    if chars.is_empty() {
                        out.push(Line { indent_cols: 1, runs: vec![], code_block: true });
                    }
                    while !chars.is_empty() {
                        let n = chars.len().min(cols - 2);
                        let part: String = chars.drain(..n).collect();
                        out.push(Line { indent_cols: 1, runs: vec![Run { text: part, style: Style { code: true, ..Default::default() } }], code_block: true });
                    }
                }
            }
        }
    }
    out
}

/// Greedy word wrap of styled spans.
fn wrap(spans: &[Span], cols: usize, first_indent: usize, rest_indent: usize, marker: Option<String>, out: &mut Vec<Line>) {
    // flatten to styled chars; "\n" forces a break
    let mut chars: Vec<(char, Style)> = Vec::new();
    for s in spans {
        for ch in s.text.chars() {
            chars.push((ch, s.style.clone()));
        }
    }
    let width = |indent: usize| cols.saturating_sub(indent).max(4);
    let mut line_chars: Vec<(char, Style)> = Vec::new();
    let mut first = true;
    let mut lines_made = 0;
    let mut i = 0;
    let push_line = |lc: &mut Vec<(char, Style)>, first: &mut bool, out: &mut Vec<Line>, marker: &Option<String>| {
        while lc.last().map(|(c, _)| *c == ' ').unwrap_or(false) {
            lc.pop();
        }
        let mut runs: Vec<Run> = Vec::new();
        if *first {
            if let Some(m) = marker {
                runs.push(Run { text: format!("{m} "), style: Style::default() });
            }
        }
        for (c, st) in lc.drain(..) {
            match runs.last_mut() {
                Some(r) if r.style == st => r.text.push(c),
                _ => runs.push(Run { text: c.to_string(), style: st }),
            }
        }
        let indent = if *first { first_indent } else { rest_indent };
        out.push(Line { indent_cols: indent, runs, code_block: false });
        *first = false;
    };
    while i < chars.len() {
        let w = width(if first { first_indent + marker.as_ref().map(|m| m.chars().count() + 1).unwrap_or(0) } else { rest_indent });
        let w = if first && marker.is_some() { w } else { w };
        // next word (up to the following space or newline)
        if chars[i].0 == '\n' {
            push_line(&mut line_chars, &mut first, out, &marker);
            lines_made += 1;
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].0 != ' ' && chars[i].0 != '\n' {
            i += 1;
        }
        let word = &chars[start..i];
        // skip a single space after the word (kept as a separator)
        let sep = i < chars.len() && chars[i].0 == ' ';
        if word.is_empty() {
            // leading / repeated space
            if !line_chars.is_empty() && line_chars.len() < w {
                line_chars.push((' ', Style::default()));
            }
            i += 1;
            continue;
        }
        let need = if line_chars.is_empty() { word.len() } else { line_chars.len() + word.len() };
        if need > w && !line_chars.is_empty() {
            push_line(&mut line_chars, &mut first, out, &marker);
            lines_made += 1;
        }
        let w = width(if first { first_indent + marker.as_ref().map(|m| m.chars().count() + 1).unwrap_or(0) } else { rest_indent });
        let mut rest = word;
        while rest.len() > w {
            // a word longer than the line: hard-break it
            let (head, tail) = rest.split_at(w);
            line_chars.extend_from_slice(head);
            push_line(&mut line_chars, &mut first, out, &marker);
            lines_made += 1;
            rest = tail;
        }
        line_chars.extend_from_slice(rest);
        if sep {
            let w = width(if first { first_indent + marker.as_ref().map(|m| m.chars().count() + 1).unwrap_or(0) } else { rest_indent });
            if line_chars.len() < w {
                line_chars.push((' ', Style::default()));
            }
            i += 1;
        }
    }
    if !line_chars.is_empty() || lines_made == 0 {
        push_line(&mut line_chars, &mut first, out, &marker);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(blocks: &[Block]) -> Vec<String> {
        layout(blocks, 40).iter().map(|l| l.text()).collect()
    }

    #[test]
    fn inline_styles() {
        let b = parse("plain **bold** and *italic* and `code` and ***both***");
        let Block::Paragraph(spans) = &b[0] else { panic!("{b:?}") };
        let find = |t: &str| spans.iter().find(|s| s.text == t).unwrap_or_else(|| panic!("no span {t:?} in {spans:?}")).style.clone();
        assert_eq!(find("plain "), Style::default());
        assert_eq!(find("bold"), Style { bold: true, italic: false, code: false });
        assert_eq!(find("italic"), Style { bold: false, italic: true, code: false });
        assert_eq!(find("code"), Style { bold: false, italic: false, code: true });
        assert_eq!(find("both"), Style { bold: true, italic: true, code: false });
    }

    #[test]
    fn lists_ordered_unordered_and_nested() {
        let b = parse("- one\n- two\n  - nested\n\n1. first\n2. second");
        let items: Vec<(usize, String, String)> = b.iter().filter_map(|x| if let Block::ListItem { depth, marker, spans } = x { Some((*depth, marker.clone(), spans.iter().map(|s| s.text.as_str()).collect::<String>())) } else { None }).collect();
        assert_eq!(items, vec![(0, "•".into(), "one".into()), (0, "•".into(), "two".into()), (1, "•".into(), "nested".into()), (0, "1.".into(), "first".into()), (0, "2.".into(), "second".into())]);
    }

    #[test]
    fn headings_are_bold_and_code_blocks_keep_their_lines() {
        let b = parse("# Title\n\n```rust\nfn main() {\n    let x = 1;\n}\n```\n");
        let Block::Heading(h) = &b[0] else { panic!() };
        assert!(h[0].style.bold);
        let Block::CodeBlock(lines) = &b[1] else { panic!("{b:?}") };
        assert_eq!(lines, &vec!["fn main() {".to_string(), "    let x = 1;".to_string(), "}".to_string()]);
    }

    #[test]
    fn soft_and_hard_breaks() {
        assert_eq!(text(&parse("a\nb")), vec!["a b"], "soft break is a space");
        assert_eq!(text(&parse("a  \nb")), vec!["a", "b"], "hard break is a new line");
    }

    #[test]
    fn wrapping_respects_the_column_limit_and_hangs_list_indent() {
        let long = "word ".repeat(30);
        let lines = layout(&parse(&long), 40);
        assert!(lines.len() >= 4);
        assert!(lines.iter().all(|l| l.cols() <= 40), "{:?}", lines.iter().map(|l| l.cols()).collect::<Vec<_>>());
        assert!(lines.iter().all(|l| !l.text().ends_with(' ')), "no trailing spaces");
        let l = layout(&parse(&format!("- {}", "item ".repeat(20))), 30);
        assert!(l[0].text().starts_with("• item"));
        assert_eq!(l[1].indent_cols, 2, "continuation lines hang under the text, not the bullet");
        assert!(l.iter().all(|x| x.cols() <= 30));
    }

    #[test]
    fn a_word_longer_than_the_line_is_hard_broken() {
        let lines = layout(&parse(&"x".repeat(100)), 20);
        assert!(lines.len() >= 5 && lines.iter().all(|l| l.cols() <= 20));
        assert_eq!(lines.iter().map(|l| l.text()).collect::<String>(), "x".repeat(100));
    }

    #[test]
    fn code_blocks_are_not_reflowed_but_are_cut_at_the_width() {
        let lines = layout(&parse(&format!("```\n{}\n```", "y".repeat(60))), 20);
        assert!(lines.iter().all(|l| l.code_block && l.cols() <= 20));
        assert_eq!(lines.iter().map(|l| l.text()).collect::<String>(), "y".repeat(60));
    }

    #[test]
    fn blocks_are_separated_by_one_blank_line_but_list_items_are_not() {
        let t = text(&parse("para one\n\npara two\n\n- a\n- b\n\nafter"));
        assert_eq!(t, vec!["para one", "", "para two", "", "• a", "• b", "", "after"]);
    }

    #[test]
    fn unsupported_markup_degrades_to_text_and_never_panics() {
        for md in ["[link](http://x.test)", "![img](x.png)", "<b>html</b>", "| a | b |\n|---|---|\n| 1 | 2 |", "> quote", "~~strike~~", "---", "", "   ", "\n\n\n", "*", "**", "`", "```", "- ", "1.", "#", "\\", "&amp; &lt;"] {
            let lines = layout(&parse(md), 40);
            assert!(lines.iter().all(|l| l.cols() <= 40), "{md:?}");
        }
        assert!(text(&parse("[the link](http://x.test)")).join(" ").contains("the link"));
    }

    #[test]
    fn punctuation_soup_does_not_panic() {
        let alphabet = ['*', '_', '`', '#', '-', '>', '[', ']', '(', ')', '\n', ' ', 'a', '1', '.', '~', '|', '\\'];
        let mut seed = 12345u64;
        for _ in 0..300 {
            let mut s = String::new();
            for _ in 0..80 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s.push(alphabet[(seed >> 33) as usize % alphabet.len()]);
            }
            let lines = layout(&parse(&s), 30);
            assert!(lines.iter().all(|l| l.cols() <= 30), "{s:?}");
        }
    }

    #[test]
    fn styles_survive_wrapping() {
        let lines = layout(&parse(&format!("{} **{}bold**", "a".repeat(30), "bold ".repeat(9))), 30);
        assert!(lines.iter().any(|l| l.runs.iter().any(|r| r.style.bold)));
    }
}
