//! Markdown-lite: the subset a chat transcript needs, rendered to rows of styled text.
//!
//! Paragraphs, headings, fenced code, lists (nested, ordered or not, with task markers), block quotes, rules and the
//! inline emphasis, strong, strike, code and link. Everything else flows through as plain text: no tables, no HTML, no
//! images, no syntax highlighting. The parser is `pulldown-cmark`; the layout is ours so every row is final the moment
//! it is built: a row never depends on a later row.
//!
//! Each [`Row`] also says where its source text ends and what a continuation of its block would be indented with, so
//! a streaming message can commit the rows that have scrolled out of the live region and carry on with the rest of
//! the block (`stream.rs`).

use crate::style::{Palette, Role, Style};
use crate::text::Line;
use crate::width::{clean, display_width, prefix_within};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use unicode_segmentation::UnicodeSegmentation;

/// One finished row of a block.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) line: Line,
    /// The byte offset in the rendered source where this row's text ends; `None` where the source cannot be cut
    /// (inside a word that was split, or text the parser rewrote).
    pub(crate) src_end: Option<usize>,
    /// What a row that continues this row's block starts with (a hanging indent, a quote gutter).
    pub(crate) rest: Line,
    /// Whether the row is inside a code block.
    pub(crate) code: bool,
    /// The block of text this row belongs to (rows of one wrapped paragraph or one code block share it).
    pub(crate) leaf: u32,
    /// Whether this row begins a block that parses the same on its own: a top-level paragraph, heading, rule or code
    /// block, or the first paragraph of a top-level list item. The source before it can be committed and the source
    /// from it on rendered afresh.
    pub(crate) fresh: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AtomKind {
    Word,
    Space,
    Break,
}

struct Atom {
    kind: AtomKind,
    text: String,
    style: Style,
    src_end: usize,
    /// Whether `src_end - text.len()` is where the text starts in the source.
    exact: bool,
    /// The outermost inline element (emphasis, strong, strike, code, link) the atom sits in; 0 for none. A row break
    /// between two atoms of one element is not a place the source can be cut.
    inline: u32,
}

struct CodeLine {
    text: String,
    start: usize,
    exact: bool,
}

struct Container {
    first: Line,
    rest: Line,
    used: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaf {
    None,
    Paragraph,
    Heading,
    Code,
}

/// The fence state after one source line: `Some((marker, run))` inside a fenced code block.
fn scan_fence(line: &str, fence: Option<(char, usize)>) -> Option<(char, usize)> {
    let trimmed = line.trim_end_matches(['\n', '\r']);
    let stripped = trimmed.trim_start_matches(' ');
    let marker = stripped.chars().next().filter(|c| *c == '`' || *c == '~');
    let Some(mark) = marker.filter(|_| trimmed.len() - stripped.len() <= 3) else {
        return fence;
    };
    let run = stripped.chars().take_while(|c| *c == mark).count();
    match fence {
        None if run >= 3 => Some((mark, run)),
        Some((open_mark, open_run))
            if open_mark == mark
                && run >= open_run
                && stripped.trim_matches(mark).trim().is_empty() =>
        {
            None
        }
        Some(_) | None => fence,
    }
}

/// The fence state at the end of `src`, given the state at its start.
pub(crate) fn fence_at(src: &str, start: Option<(char, usize)>) -> Option<(char, usize)> {
    src.split_inclusive('\n')
        .fold(start, |fence, line| scan_fence(line, fence))
}

/// Splits a message's source at the blank lines that end a block, except inside a fenced code block. The last piece is
/// the open one: it has not ended yet. Rendering the pieces one by one gives the same rows as rendering them together
/// because a block never spans a split. `fence` is the fence the source begins inside, if any.
pub(crate) fn split_chunks(src: &str, fence: Option<(char, usize)>) -> (Vec<&str>, &str) {
    let mut closed = Vec::new();
    let mut start = 0usize;
    let mut fence = fence;
    let mut offset = 0usize;
    let mut pending_blank = false;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\n', '\r']);
        if pending_blank && !trimmed.trim().is_empty() {
            if let Some(chunk) = src.get(start..offset) {
                closed.push(chunk);
            }
            start = offset;
            pending_blank = false;
        }
        fence = scan_fence(line, fence);
        if fence.is_none() && trimmed.trim().is_empty() && line.ends_with('\n') {
            pending_blank = true;
        }
        offset += line.len();
    }
    (closed, src.get(start..).unwrap_or(""))
}

/// Renders one chunk of source to rows at `width`. With `cont`, the first block's rows start with that prefix instead
/// of the one its containers give (the block began in a part of the source that was already committed).
pub(crate) fn render(src: &str, width: u16, palette: Palette, cont: Option<&Line>) -> Vec<Row> {
    let mut renderer = Renderer {
        width: width.max(1),
        palette,
        rows: Vec::new(),
        containers: Vec::new(),
        atoms: Vec::new(),
        styles: vec![Style::DEFAULT],
        leaf: Leaf::None,
        lists: Vec::new(),
        code: Vec::new(),
        link: None,
        cont: cont.cloned(),
        leaf_end: 0,
        quote_depth: 0,
        inline_depth: 0,
        inline_outer: 0,
        inline_count: 0,
        leaf_count: 0,
    };
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for (event, range) in Parser::new_ext(src, options).into_offset_iter() {
        renderer.event(event, range.start, range.end);
    }
    renderer.rows
}

struct Renderer {
    width: u16,
    palette: Palette,
    rows: Vec<Row>,
    containers: Vec<Container>,
    atoms: Vec<Atom>,
    styles: Vec<Style>,
    leaf: Leaf,
    lists: Vec<Option<u64>>,
    code: Vec<CodeLine>,
    link: Option<String>,
    cont: Option<Line>,
    leaf_end: usize,
    quote_depth: u32,
    inline_depth: u32,
    inline_outer: u32,
    inline_count: u32,
    leaf_count: u32,
}

impl Renderer {
    fn open_inline(&mut self) {
        if self.inline_depth == 0 {
            self.inline_count += 1;
            self.inline_outer = self.inline_count;
        }
        self.inline_depth += 1;
    }

    fn close_inline(&mut self) {
        self.inline_depth = self.inline_depth.saturating_sub(1);
        if self.inline_depth == 0 {
            self.inline_outer = 0;
        }
    }

    fn next_leaf(&mut self) -> u32 {
        self.leaf_count += 1;
        self.leaf_count
    }

    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or(Style::DEFAULT)
    }

    fn push_style(&mut self, f: impl FnOnce(Style) -> Style) {
        let next = f(self.style());
        self.styles.push(next);
    }

    fn event(&mut self, event: Event<'_>, start: usize, end: usize) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag, end),
            Event::Text(text) => {
                self.leaf_end = end;
                if self.leaf == Leaf::Code {
                    self.code_text(&text, start, end);
                } else {
                    self.words(&text, self.style(), start, end, true);
                }
            }
            Event::Code(text) => {
                self.leaf_end = end;
                let style = self.palette.style(Role::Code);
                self.open_inline();
                self.words(&text, style, start, end, false);
                self.close_inline();
            }
            Event::Html(text)
            | Event::InlineHtml(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text) => {
                self.leaf_end = end;
                self.words(&text, self.style(), start, end, false);
            }
            Event::FootnoteReference(label) => {
                let text = format!("[^{label}]");
                self.words(&text, self.palette.style(Role::Dim), start, end, false);
            }
            Event::SoftBreak => self.mark(AtomKind::Space, end),
            Event::HardBreak => self.mark(AtomKind::Break, end),
            Event::Rule => {
                let rule: String = "─".repeat(usize::from(self.width.min(40)));
                let fresh = self.containers.is_empty() && self.cont.is_none();
                let prefix = self.take_prefix();
                let mut line = prefix.0;
                line.push_text(&rule, self.palette.style(Role::Dim));
                let leaf = self.next_leaf();
                self.rows.push(Row {
                    line,
                    src_end: Some(end),
                    rest: prefix.1,
                    code: false,
                    leaf,
                    fresh,
                });
            }
            Event::TaskListMarker(done) => {
                let glyph = if done { "☑ " } else { "☐ " };
                self.words(glyph, self.palette.style(Role::Accent), start, start, false);
            }
        }
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "pulldown-cmark's Tag grows with its option set; markdown-lite enables two options and lets every other tag's text flow through unstyled"
    )]
    fn start(&mut self, tag: Tag<'_>) {
        let palette = self.palette;
        match tag {
            Tag::Paragraph => self.begin_leaf(Leaf::Paragraph),
            Tag::Heading { level, .. } => {
                self.begin_leaf(Leaf::Heading);
                let strong = matches!(
                    level,
                    pulldown_cmark::HeadingLevel::H1 | pulldown_cmark::HeadingLevel::H2
                );
                let base = if strong {
                    palette.style(Role::Accent)
                } else {
                    Style::DEFAULT
                };
                self.push_style(|_| base.bold());
            }
            Tag::CodeBlock(kind) => {
                self.begin_leaf(Leaf::Code);
                let (CodeBlockKind::Fenced(_) | CodeBlockKind::Indented) = kind;
            }
            Tag::BlockQuote(_) => {
                let gutter = Line::styled("▎ ", palette.style(Role::Dim));
                self.containers.push(Container {
                    first: gutter.clone(),
                    rest: gutter,
                    used: false,
                });
                self.quote_depth += 1;
                self.push_style(Style::italic);
            }
            Tag::List(first) => {
                self.flush_leaf(self.leaf_end);
                self.lists.push(first);
            }
            Tag::Item => {
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let text = format!("{n}. ");
                        *n += 1;
                        text
                    }
                    Some(None) | None => {
                        (if self.lists.len() > 1 { "◦ " } else { "• " }).to_owned()
                    }
                };
                let pad = " ".repeat(usize::from(display_width(&marker)));
                self.containers.push(Container {
                    first: Line::styled(&marker, palette.style(Role::Accent)),
                    rest: Line::styled(&pad, Style::DEFAULT),
                    used: false,
                });
            }
            Tag::Emphasis => {
                self.open_inline();
                self.push_style(Style::italic);
            }
            Tag::Strong => {
                self.open_inline();
                self.push_style(Style::bold);
            }
            Tag::Strikethrough => {
                self.open_inline();
                self.push_style(Style::dim);
            }
            Tag::Link { dest_url, .. } => {
                self.open_inline();
                self.link = Some(dest_url.to_string());
                let link = palette.style(Role::Link);
                self.push_style(|_| link);
            }
            Tag::Image { .. } => {
                self.open_inline();
                self.words("[image: ", palette.style(Role::Dim), 0, 0, false);
                self.push_style(|_| palette.style(Role::Dim));
            }
            _ => {}
        }
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "pulldown-cmark's TagEnd grows with its option set; the tags markdown-lite does not enable never open a container here"
    )]
    fn end(&mut self, tag: TagEnd, end: usize) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock => self.flush_leaf(end),
            TagEnd::BlockQuote(_) => {
                self.containers.pop();
                self.quote_depth = self.quote_depth.saturating_sub(1);
                self.styles.pop();
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Item => {
                self.flush_leaf(end);
                self.containers.pop();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
                self.close_inline();
            }
            TagEnd::Link => {
                self.styles.pop();
                if let Some(url) = self.link.take() {
                    let dim = self.palette.style(Role::Dim);
                    self.words(&format!(" ({url})"), dim, end, end, false);
                }
                self.close_inline();
            }
            TagEnd::Image => {
                self.styles.pop();
                self.words("]", self.palette.style(Role::Dim), end, end, false);
                self.close_inline();
            }
            _ => {}
        }
        if matches!(tag, TagEnd::Heading(_)) {
            self.styles.pop();
        }
    }

    fn begin_leaf(&mut self, leaf: Leaf) {
        self.flush_leaf(self.leaf_end);
        self.leaf = leaf;
        self.atoms.clear();
        self.code.clear();
    }

    fn mark(&mut self, kind: AtomKind, end: usize) {
        self.atoms.push(Atom {
            kind,
            text: String::new(),
            style: self.style(),
            src_end: end,
            exact: false,
            inline: self.inline_outer,
        });
    }

    fn code_text(&mut self, text: &str, start: usize, end: usize) {
        let exact = text.len() == end - start;
        let mut at = start;
        for piece in text.split_inclusive('\n') {
            let line = piece.trim_end_matches('\n').trim_end_matches('\r');
            self.code.push(CodeLine {
                text: clean(line),
                start: at,
                exact,
            });
            at += piece.len();
        }
    }

    /// Splits `text` into words and single spaces. `source_exact` says the text is the source slice byte for byte, so
    /// each word's end can be placed in the source.
    fn words(&mut self, text: &str, style: Style, start: usize, end: usize, source_exact: bool) {
        if self.leaf == Leaf::None {
            self.leaf = Leaf::Paragraph;
        }
        let cleaned = clean(text);
        let exact = source_exact && text.len() == end - start && cleaned.len() == text.len();
        let inline = if exact || self.inline_outer != 0 {
            self.inline_outer
        } else {
            self.inline_count += 1;
            self.inline_count
        };
        let mut run_start = 0usize;
        let mut run_blank: Option<bool> = None;
        let mut pieces: Vec<(usize, &str, bool)> = Vec::new();
        for (index, c) in cleaned.char_indices() {
            let blank = c.is_whitespace();
            if let Some(kind) = run_blank.filter(|kind| *kind != blank) {
                pieces.push((run_start, cleaned.get(run_start..index).unwrap_or(""), kind));
                run_start = index;
            }
            run_blank = Some(blank);
        }
        if let Some(kind) = run_blank {
            pieces.push((run_start, cleaned.get(run_start..).unwrap_or(""), kind));
        }
        for (index, piece, blank) in pieces {
            let at = if exact {
                start + index + piece.len()
            } else {
                end
            };
            let kind = if blank {
                AtomKind::Space
            } else {
                AtomKind::Word
            };
            let text = if blank {
                String::new()
            } else {
                piece.to_owned()
            };
            self.atoms.push(Atom {
                kind,
                text,
                style,
                src_end: at,
                exact,
                inline,
            });
        }
    }

    /// The prefix for the next row of a leaf: the first-row prefix of each container (once) or its rest prefix, and the
    /// prefix of the rows after it.
    fn take_prefix(&mut self) -> (Line, Line) {
        let mut first = Line::new();
        let mut rest = Line::new();
        for container in &mut self.containers {
            first.append(if container.used {
                &container.rest
            } else {
                &container.first
            });
            rest.append(&container.rest);
            container.used = true;
        }
        if let Some(cont) = self.cont.take() {
            return (cont.clone(), cont);
        }
        (first, rest)
    }

    fn flush_leaf(&mut self, _end: usize) {
        let leaf = std::mem::replace(&mut self.leaf, Leaf::None);
        match leaf {
            Leaf::None => {}
            Leaf::Paragraph | Leaf::Heading => {
                let atoms = std::mem::take(&mut self.atoms);
                if !atoms.is_empty() {
                    let fresh = self.is_fresh(leaf);
                    let (first, rest) = self.take_prefix();
                    let cuttable = leaf == Leaf::Paragraph && self.containers.is_empty();
                    self.layout(&atoms, &first, &rest, fresh, cuttable);
                }
            }
            Leaf::Code => self.layout_code(),
        }
    }

    /// Whether the leaf about to be laid out parses the same on its own (see [`Row::fresh`]).
    fn is_fresh(&self, leaf: Leaf) -> bool {
        if self.cont.is_some() || self.quote_depth > 0 {
            return false;
        }
        match self.containers.as_slice() {
            [] => true,
            [item] => leaf == Leaf::Paragraph && !item.used,
            _ => false,
        }
    }

    fn layout_code(&mut self) {
        let fresh = self.is_fresh(Leaf::Code);
        let cuttable = self.containers.is_empty() && self.cont.is_none();
        let leaf = self.next_leaf();
        let first_row = self.rows.len();
        let (first, rest) = self.take_prefix();
        let gutter = Line::styled("▏ ", self.palette.style(Role::Dim));
        let mut prefix = first;
        prefix.append(&gutter);
        let mut rest_prefix = rest;
        rest_prefix.append(&gutter);
        let style = self.palette.style(Role::Code);
        let avail = self.width.saturating_sub(prefix.width()).max(1);
        for code in std::mem::take(&mut self.code) {
            let mut remaining = code.text.as_str();
            let mut used = 0usize;
            loop {
                let mut take = prefix_within(remaining, avail);
                if take.is_empty() && !remaining.is_empty() {
                    take = remaining.graphemes(true).next().unwrap_or("");
                }
                let mut line = prefix.clone();
                line.push_text(take, style);
                used += take.len();
                remaining = remaining.get(take.len()..).unwrap_or("");
                let src_end = (code.exact && cuttable).then_some(code.start + used);
                let fresh = fresh && self.rows.len() == first_row;
                self.rows.push(Row {
                    line,
                    src_end,
                    rest: rest_prefix.clone(),
                    code: true,
                    leaf,
                    fresh,
                });
                if remaining.is_empty() {
                    break;
                }
            }
        }
        // The closing fence follows the last row: the source cannot be cut after it.
        if let Some(last) = self.rows.get_mut(first_row..).and_then(<[Row]>::last_mut) {
            last.src_end = None;
        }
    }

    fn layout(&mut self, atoms: &[Atom], first: &Line, rest: &Line, fresh: bool, cuttable: bool) {
        let width = self.width;
        let leaf = self.next_leaf();
        let first = if first.width() >= width {
            Line::new()
        } else {
            first.clone()
        };
        let rest = if rest.width() >= width {
            Line::new()
        } else {
            rest.clone()
        };
        let mut wrap = Wrap {
            width,
            used: first.width(),
            line: first,
            rest,
            has_text: false,
            space: None,
            rows: Vec::new(),
            end: Some(0),
            leaf,
            fresh,
            ids: Vec::new(),
            head: None,
            tail: 0,
        };
        let mut i = 0usize;
        while let Some(atom) = atoms.get(i) {
            match atom.kind {
                AtomKind::Space => {
                    if wrap.has_text {
                        wrap.space = Some(atom.style);
                    }
                    wrap.end = Some(atom.src_end);
                    i += 1;
                }
                AtomKind::Break => {
                    wrap.end = Some(atom.src_end);
                    wrap.finish();
                    i += 1;
                }
                AtomKind::Word => {
                    let unit_end = atoms
                        .iter()
                        .skip(i)
                        .take_while(|a| a.kind == AtomKind::Word)
                        .count()
                        + i;
                    let unit: Vec<&Atom> = atoms.iter().take(unit_end).skip(i).collect();
                    let unit_width = unit
                        .iter()
                        .fold(0u16, |sum, a| sum.saturating_add(display_width(&a.text)));
                    let gap = u16::from(wrap.space.is_some());
                    if wrap.has_text && wrap.used + gap + unit_width > width {
                        wrap.finish();
                    }
                    for member in unit {
                        wrap.end = Some(member.src_end);
                        wrap.word(member);
                    }
                    i = unit_end;
                }
            }
        }
        wrap.end = atoms.last().map(|a| a.src_end);
        if wrap.has_text {
            wrap.finish();
        }
        // A row may end the source only where the rows after it can be rendered from the rest of the source: not
        // inside an inline element, and not in a block (a list item, a quote, a heading) whose context the rest of the
        // source would lose.
        let last = wrap.rows.len().saturating_sub(1);
        for (index, (row, pair)) in wrap
            .rows
            .iter_mut()
            .zip(wrap.ids.windows(2).map(Some).chain(std::iter::repeat(None)))
            .enumerate()
        {
            let inside = matches!(pair, Some([(_, tail), (head, _)]) if *tail != 0 && tail == head);
            if inside || (!cuttable && index < last) {
                row.src_end = None;
            }
        }
        self.rows.extend(wrap.rows);
    }
}

/// Greedy line filling: the state of the row being built.
struct Wrap {
    width: u16,
    used: u16,
    line: Line,
    rest: Line,
    has_text: bool,
    space: Option<Style>,
    rows: Vec<Row>,
    end: Option<usize>,
    leaf: u32,
    /// Whether the first row of the leaf is a fresh start.
    fresh: bool,
    /// Per finished row: the inline element of its first and of its last word.
    ids: Vec<(u32, u32)>,
    head: Option<u32>,
    tail: u32,
}

impl Wrap {
    fn finish(&mut self) {
        let line = std::mem::replace(&mut self.line, self.rest.clone());
        let fresh = self.fresh && self.rows.is_empty();
        self.rows.push(Row {
            line,
            src_end: self.end,
            rest: self.rest.clone(),
            code: false,
            leaf: self.leaf,
            fresh,
        });
        self.ids.push((self.head.take().unwrap_or(0), self.tail));
        self.used = self.rest.width();
        self.has_text = false;
        self.space = None;
    }

    /// Places one word, cutting it by cells when it is longer than a row.
    fn word(&mut self, atom: &Atom) {
        let mut remaining: &str = &atom.text;
        loop {
            if self.has_text
                && let Some(style) = self.space.take()
                && self.used + 1 < self.width
            {
                self.line.push_text(" ", style);
                self.used += 1;
            }
            self.space = None;
            let take = prefix_within(remaining, self.width.saturating_sub(self.used));
            if take.is_empty() && !remaining.is_empty() {
                if self.has_text {
                    self.finish();
                    continue;
                }
                // A single grapheme wider than a whole row: draw it anyway, alone.
                let one = remaining.graphemes(true).next().unwrap_or("");
                self.line.push_text(one, atom.style);
                self.head.get_or_insert(atom.inline);
                self.tail = atom.inline;
                self.has_text = true;
                remaining = remaining.get(one.len()..).unwrap_or("");
            } else {
                self.line.push_text(take, atom.style);
                self.head.get_or_insert(atom.inline);
                self.tail = atom.inline;
                self.used += display_width(take);
                self.has_text |= !take.is_empty();
                remaining = remaining.get(take.len()..).unwrap_or("");
            }
            if remaining.is_empty() {
                break;
            }
            self.end = atom.exact.then(|| atom.src_end - remaining.len());
            self.finish();
            self.end = Some(atom.src_end);
        }
    }
}

/// The plain text of rows, for tests and logs.
#[cfg(test)]
pub(crate) fn plain(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|row| row.line.plain()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Theme};
    use crate::text::Span;

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    fn rows(src: &str, width: u16) -> Vec<String> {
        plain(&render(src, width, palette(), None))
    }

    #[test]
    fn paragraph_wraps_at_word_boundaries() {
        assert_eq!(
            rows("one two three four", 9),
            ["one two", "three", "four"],
            "greedy wrap, no word cut"
        );
    }

    #[test]
    fn long_word_and_wide_text_wrap_without_splitting_a_cluster() {
        assert_eq!(
            rows("abcdefghij", 4),
            ["abcd", "efgh", "ij"],
            "a word longer than the row is cut by cells"
        );
        assert_eq!(
            rows("한글한글한", 5),
            ["한글", "한글", "한"],
            "a wide syllable never straddles the edge"
        );
    }

    #[test]
    fn lists_hang_their_indent() {
        let out = rows("- alpha beta gamma\n- delta\n\n1. one\n2. two", 13);
        assert_eq!(
            out,
            ["• alpha beta", "  gamma", "• delta", "1. one", "2. two"],
            "bullets and numbers; wrapped text under the text"
        );
    }

    #[test]
    fn code_fence_keeps_lines_and_gutter() {
        let out = rows("```rust\nlet a = 1;\n\nlet b = 2;\n```", 20);
        assert_eq!(
            out,
            ["▏ let a = 1;", "▏ ", "▏ let b = 2;"],
            "one row per source line, blank lines kept"
        );
    }

    #[test]
    fn inline_styles_and_links() {
        let out = rows("a **b** `c` [d](http://x.y)", 40);
        assert_eq!(
            out,
            ["a b c d (http://x.y)"],
            "emphasis marks are consumed; a link shows its target"
        );
        let styled = render("`c`", 10, palette(), None);
        assert_eq!(
            styled
                .first()
                .and_then(|r| r.line.spans().first())
                .map(Span::style),
            Some(palette().style(Role::Code)),
            "inline code takes the code role"
        );
    }

    #[test]
    fn quote_and_rule_and_heading() {
        let out = rows("> quoted\n\n---\n\n# Title", 20);
        assert_eq!(
            out,
            ["▎ quoted", &"─".repeat(20), "Title"],
            "quote gutter, rule, heading text"
        );
        assert_eq!(
            rows("---", 60),
            ["─".repeat(40)],
            "a rule never runs past 40 cells, however wide the terminal"
        );
    }

    #[test]
    fn nested_bullets_use_their_own_marker() {
        assert_eq!(
            rows("- a\n  - b\n- c", 20),
            ["• a", "  ◦ b", "• c"],
            "the first level is a bullet, the nested one a ring"
        );
    }

    #[test]
    fn emphasis_strong_and_links_have_their_own_styles() {
        use crate::style::Attrs;
        let style_of = |src: &str| {
            render(src, 20, palette(), None)
                .first()
                .and_then(|row| row.line.spans().first().map(Span::style))
                .unwrap_or_default()
        };
        assert!(
            style_of("*e*").attrs.contains(Attrs::ITALIC)
                && !style_of("*e*").attrs.contains(Attrs::BOLD),
            "emphasis is italic and not bold"
        );
        assert!(
            style_of("**s**").attrs.contains(Attrs::BOLD)
                && !style_of("**s**").attrs.contains(Attrs::ITALIC),
            "strong is bold and not italic"
        );
        assert_eq!(
            style_of("[l](http://x.y)").fg,
            palette().style(Role::Link).fg,
            "a link takes the link colour"
        );
    }

    #[test]
    fn split_keeps_fences_whole_and_leaves_an_open_tail() {
        let (closed, open) = split_chunks(
            "para one\n\n```\ncode\n\nstill code\n```\n\nopen tail",
            None,
        );
        assert_eq!(
            closed,
            ["para one\n\n", "```\ncode\n\nstill code\n```\n\n"],
            "a blank line inside a fence does not end the block"
        );
        assert_eq!(open, "open tail", "the last piece is open");
        let (closed, open) = split_chunks("no blank yet\nsecond line", None);
        assert!(
            closed.is_empty() && open == "no blank yet\nsecond line",
            "nothing closes without a blank line"
        );
    }

    #[test]
    fn rows_know_where_their_source_ends() {
        let src = "alpha beta gamma delta";
        let out = render(src, 11, palette(), None);
        let ends: Vec<Option<usize>> = out.iter().map(|r| r.src_end).collect();
        assert_eq!(
            ends,
            [Some(11), Some(22)],
            "the first row ends after 'beta' and the space behind it, the second after 'delta': {ends:?}"
        );
    }

    #[test]
    fn continuation_prefix_replaces_the_container_prefix() {
        let cont = Line::styled("  ", Style::DEFAULT);
        let out = plain(&render("rest of the item text", 14, palette(), Some(&cont)));
        assert_eq!(
            out,
            ["  rest of the", "  item text"],
            "a continued list item keeps its hanging indent"
        );
    }
}
