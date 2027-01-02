mod parser;

use std::sync::Arc;

use self::parser::{Alignment, CodeBlockKind, Event, HeadingLevel, Tag, TagEnd};
use crate::highlight::{HlState, Lang, highlight_line};
use crate::layout::CODE_HEADER_MIN_ROWS;
use crate::link;
use crate::style::{Palette, Role, Style, Tint};
use crate::text::{Line, Span};
use crate::width::{clean, clean_cow, display_width, prefix_within};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodeResume {
    pub(crate) lang: Lang,
    pub(crate) state: HlState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeHeader {
    Drawn,
    Left,
}

impl CodeHeader {
    pub(crate) const fn at(rows: u16) -> Self {
        if rows >= CODE_HEADER_MIN_ROWS {
            Self::Drawn
        } else {
            Self::Left
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NextItem {
    number: u64,
    mark: u8,
}

#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) line: Line,
    pub(crate) src_end: Option<usize>,
    pub(crate) rest: Line,
    pub(crate) code: Option<CodeResume>,
    pub(crate) leaf: u32,
    pub(crate) fresh: bool,
    pub(crate) next_item: Option<NextItem>,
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
    href: Option<Arc<str>>,
    src_start: usize,
    src_end: usize,
    exact: bool,
    is_text: bool,
    inline: u32,
}

struct CodeLine {
    text: String,
    start: usize,
    raw_len: usize,
    exact: bool,
}

struct Container {
    first: Line,
    rest: Line,
    used: bool,
    rows_before: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Paragraph,
    Heading,
}

enum ActiveLeaf {
    None,
    Text { kind: TextKind, atoms: Vec<Atom> },
    Code { info: String, lines: Vec<CodeLine> },
}

struct ActiveLink {
    url: String,
    href: Option<Arc<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TableSection {
    Head,
    Body,
}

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

pub(crate) fn fence_at(src: &str, start: Option<(char, usize)>) -> Option<(char, usize)> {
    src.split_inclusive('\n')
        .fold(start, |fence, line| scan_fence(line, fence))
}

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

pub(crate) fn render_with(
    src: &str,
    width: u16,
    palette: Palette,
    cont: Option<&Line>,
    code_resume: Option<CodeResume>,
    next_item: Option<NextItem>,
    header: CodeHeader,
) -> Vec<Row> {
    let mut renderer = Renderer {
        width: width.max(1),
        palette,
        header,
        rows: Vec::new(),
        containers: Vec::new(),
        styles: vec![Style::DEFAULT],
        leaf: ActiveLeaf::None,
        lists: Vec::new(),
        list_mark: None,
        code_resume,
        next_item,
        table: None,
        links: Vec::new(),
        cont: cont.cloned(),
        leaf_end: 0,
        quote_depth: 0,
        inline_depth: 0,
        inline_outer: 0,
        inline_count: 0,
        leaf_count: 0,
    };
    parser::parse(src, &mut |event, start, end| {
        let is_on_top = renderer.lists.is_empty() && renderer.containers.is_empty();
        if is_on_top {
            renderer.meets(&event, src.get(start..).unwrap_or(""));
        }
        renderer.event(event, start, end);
    });
    renderer.rows
}

#[derive(Default)]
struct TableCell {
    line: Line,
    len: usize,
    src_end: Option<usize>,
    breaks: Vec<usize>,
}

impl TableCell {
    fn push(&mut self, span: Span, source: Option<(usize, usize)>) {
        let is_joined = source.is_some_and(|(start, _)| self.src_end == Some(start));
        if !is_joined && self.breaks.last() != Some(&self.len) {
            self.breaks.push(self.len);
        }
        self.src_end = source.map(|(_, end)| end);
        self.len += span.text().len();
        self.line.push(span);
    }
}

struct TableState {
    alignments: Vec<Alignment>,
    header: Vec<Line>,
    body: Vec<Vec<Line>>,
    current_row: Vec<Line>,
    cell: TableCell,
    section: TableSection,
}

struct Renderer {
    width: u16,
    palette: Palette,
    header: CodeHeader,
    rows: Vec<Row>,
    containers: Vec<Container>,
    styles: Vec<Style>,
    leaf: ActiveLeaf,
    lists: Vec<Option<u64>>,
    list_mark: Option<u8>,
    code_resume: Option<CodeResume>,
    next_item: Option<NextItem>,
    table: Option<TableState>,
    links: Vec<ActiveLink>,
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
                if let Some(table) = &mut self.table {
                    let style = self.styles.last().copied().unwrap_or(Style::DEFAULT);
                    let href = self.links.last().and_then(|link| link.href.clone());
                    table.cell.push(
                        Span::new(&text, style).with_arc_href(href),
                        Some((start, end)),
                    );
                } else if matches!(self.leaf, ActiveLeaf::Code { .. }) {
                    self.code_text(&text, start, end);
                } else {
                    self.words(&text, self.style(), start, end, true);
                }
            }
            Event::Code(text) => {
                self.leaf_end = end;
                let style = self.palette.style(Role::Code);
                let href = self.current_href();
                if let Some(table) = &mut self.table {
                    table
                        .cell
                        .push(Span::new(&text, style).with_arc_href(href), None);
                } else {
                    self.open_inline();
                    self.words(&text, style, start, end, false);
                    self.close_inline();
                }
            }
            Event::SoftBreak => {
                if let Some(table) = &mut self.table {
                    table
                        .cell
                        .push(Span::known(" ".to_owned(), Style::DEFAULT), None);
                } else {
                    self.mark(AtomKind::Space, end);
                }
            }
            Event::HardBreak => {
                if let Some(table) = &mut self.table {
                    table
                        .cell
                        .push(Span::known(" ".to_owned(), Style::DEFAULT), None);
                } else {
                    self.mark(AtomKind::Break, end);
                }
            }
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
                    code: None,
                    leaf,
                    fresh,
                    next_item: self.item_after(),
                });
            }
            Event::TaskListMarker(done) => {
                let glyph = if done { "☑ " } else { "☐ " };
                self.words(glyph, self.palette.style(Role::Accent), start, start, false);
            }
        }
    }

    fn item_after(&self) -> Option<NextItem> {
        let number = self.lists.first().copied().flatten()?;
        let mark = self.list_mark?;
        Some(NextItem { number, mark })
    }

    fn meets(&mut self, event: &Event<'_>, rest: &str) {
        match event {
            Event::Start(Tag::List(Some(_))) => {
                let mark = rest
                    .trim_start_matches(|c: char| c == ' ' || c.is_ascii_digit())
                    .bytes()
                    .next();
                self.list_mark = mark;
                self.next_item = self.next_item.filter(|next| Some(next.mark) == mark);
            }
            Event::Rule
            | Event::Start(
                Tag::Heading(_)
                | Tag::CodeBlock(_)
                | Tag::BlockQuote
                | Tag::Table(_)
                | Tag::List(None),
            ) => {
                self.next_item = None;
            }
            Event::Start(
                Tag::Paragraph
                | Tag::Item
                | Tag::TableHead
                | Tag::TableRow
                | Tag::TableCell
                | Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Link { .. }
                | Tag::Image { .. },
            )
            | Event::End(_)
            | Event::Text(_)
            | Event::Code(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::TaskListMarker(_) => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        let palette = self.palette;
        match tag {
            Tag::Paragraph => self.begin_leaf(ActiveLeaf::Text {
                kind: TextKind::Paragraph,
                atoms: Vec::new(),
            }),
            Tag::Heading(level) => {
                self.begin_leaf(ActiveLeaf::Text {
                    kind: TextKind::Heading,
                    atoms: Vec::new(),
                });
                let style = match level {
                    HeadingLevel::H1 => palette.style(Role::Accent).bold().underline(),
                    HeadingLevel::H2 => palette.style(Role::Accent).bold(),
                    HeadingLevel::H3 | HeadingLevel::H4 | HeadingLevel::H5 | HeadingLevel::H6 => {
                        Style::DEFAULT.bold()
                    }
                };
                self.push_style(|_| style);
            }
            Tag::CodeBlock(kind) => {
                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.begin_leaf(ActiveLeaf::Code {
                    info,
                    lines: Vec::new(),
                });
            }
            Tag::Table(alignments) => {
                self.flush_leaf(self.leaf_end);
                self.table = Some(TableState {
                    alignments,
                    header: Vec::new(),
                    body: Vec::new(),
                    current_row: Vec::new(),
                    cell: TableCell::default(),
                    section: TableSection::Body,
                });
            }
            Tag::TableHead => {
                if let Some(table) = &mut self.table {
                    table.section = TableSection::Head;
                    table.current_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.current_row.clear();
                }
            }
            Tag::TableCell => {
                if let Some(table) = &mut self.table {
                    table.cell = TableCell::default();
                }
            }
            Tag::BlockQuote => {
                if self.lists.is_empty() {
                    self.list_mark = None;
                }
                let gutter = Line::styled("▎ ", palette.style(Role::Dim));
                self.containers.push(Container {
                    first: gutter.clone(),
                    rest: gutter,
                    used: false,
                    rows_before: self.rows.len(),
                });
                self.quote_depth += 1;
                self.push_style(Style::italic);
            }
            Tag::List(first) => {
                self.flush_leaf(self.leaf_end);
                let goes_on = first.filter(|_| self.lists.is_empty());
                let first = goes_on
                    .and_then(|_| self.next_item.take())
                    .map(|next| next.number)
                    .or(first);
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
                    rows_before: self.rows.len(),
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
            Tag::Link { dest_url } => self.start_link(dest_url),
            Tag::Image { dest_url } => self.start_image(dest_url),
        }
    }

    fn end(&mut self, tag: TagEnd, end: usize) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading | TagEnd::CodeBlock => self.flush_leaf(end),
            TagEnd::BlockQuote => {
                self.containers.pop();
                self.quote_depth = self.quote_depth.saturating_sub(1);
                self.styles.pop();
            }
            TagEnd::List => {
                self.lists.pop();
            }
            TagEnd::Item => {
                self.flush_leaf(end);
                let item = self.containers.pop();
                let has_drawn = item.is_some_and(|item| item.rows_before < self.rows.len());
                if has_drawn
                    && let Some(src_end) = self.rows.last_mut().and_then(|row| row.src_end.as_mut())
                {
                    *src_end = end.max(*src_end);
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
                self.close_inline();
            }
            TagEnd::TableCell => {
                if let Some(table) = &mut self.table {
                    let cell = std::mem::take(&mut table.cell);
                    let cell = with_addresses(cell.line, &cell.breaks);
                    table.current_row.push(cell);
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    let row = std::mem::take(&mut table.current_row);
                    match table.section {
                        TableSection::Head => table.header = row,
                        TableSection::Body => table.body.push(row),
                    }
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    if !table.current_row.is_empty() {
                        table.header = std::mem::take(&mut table.current_row);
                    }
                    table.section = TableSection::Body;
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.layout_table(&table, end);
                }
            }
            TagEnd::Link => {
                self.styles.pop();
                self.destination(end);
                self.links.pop();
                self.close_inline();
            }
            TagEnd::Image => {
                self.styles.pop();
                self.aside("]", end);
                self.destination(end);
                self.links.pop();
                self.close_inline();
            }
        }
        if matches!(tag, TagEnd::Heading) {
            self.styles.pop();
        }
    }

    fn start_link(&mut self, url: String) {
        self.open_inline();
        let href = link::target(&url);
        self.links.push(ActiveLink { url, href });
        let link = self.palette.style(Role::Link);
        self.push_style(|_| link);
    }

    fn start_image(&mut self, url: String) {
        self.open_inline();
        let href = link::target(&url);
        self.links.push(ActiveLink { url, href });
        self.aside("[image: ", 0);
        let dim = self.palette.style(Role::Dim);
        self.push_style(|_| dim);
    }

    fn aside(&mut self, text: &str, at: usize) {
        let dim = self.palette.style(Role::Dim);
        let href = self.current_href();
        if let Some(table) = &mut self.table {
            table
                .cell
                .push(Span::new(text, dim).with_arc_href(href), None);
        } else {
            self.words(text, dim, at, at, false);
        }
    }

    fn destination(&mut self, end: usize) {
        if let Some(url) = self.links.last().map(|link| format!(" ({})", link.url)) {
            self.aside(&url, end);
        }
    }

    fn begin_leaf(&mut self, leaf: ActiveLeaf) {
        self.flush_leaf(self.leaf_end);
        self.leaf = leaf;
    }

    fn current_href(&self) -> Option<Arc<str>> {
        self.links.last().and_then(|link| link.href.clone())
    }

    fn push_atom(&mut self, atom: Atom) {
        if let ActiveLeaf::Text { atoms, .. } = &mut self.leaf {
            atoms.push(atom);
        } else {
            self.leaf = ActiveLeaf::Text {
                kind: TextKind::Paragraph,
                atoms: vec![atom],
            };
        }
    }

    fn mark(&mut self, kind: AtomKind, end: usize) {
        let style = self.style();
        let href = self.current_href();
        let inline = self.inline_outer;
        self.push_atom(Atom {
            kind,
            text: String::new(),
            style,
            href,
            src_start: end,
            src_end: end,
            exact: false,
            is_text: false,
            inline,
        });
    }

    fn code_text(&mut self, text: &str, start: usize, end: usize) {
        let ActiveLeaf::Code { lines, .. } = &mut self.leaf else {
            return;
        };
        let exact = text.len() == end - start;
        let mut at = start;
        for piece in text.split_inclusive('\n') {
            let line = piece.trim_end_matches('\n').trim_end_matches('\r');
            lines.push(CodeLine {
                text: clean(line),
                start: at,
                raw_len: line.len(),
                exact,
            });
            at += piece.len();
        }
    }

    fn words(&mut self, text: &str, style: Style, start: usize, end: usize, source_exact: bool) {
        let cleaned = clean_cow(text);
        let exact = source_exact && text.len() == end - start && cleaned.len() == text.len();
        let inline = if exact || self.inline_outer != 0 {
            self.inline_outer
        } else {
            self.inline_count += 1;
            self.inline_count
        };
        let href = self.current_href();
        if !matches!(self.leaf, ActiveLeaf::Text { .. }) {
            self.leaf = ActiveLeaf::Text {
                kind: TextKind::Paragraph,
                atoms: Vec::new(),
            };
        }
        let ActiveLeaf::Text { atoms, .. } = &mut self.leaf else {
            return;
        };
        let mut push_piece = |index: usize, piece: &str, blank: bool| {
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
            atoms.push(Atom {
                kind,
                text,
                style,
                href: href.clone(),
                src_start: if exact { start + index } else { start },
                src_end: at,
                exact,
                is_text: source_exact,
                inline,
            });
        };
        let mut run_start = 0usize;
        let mut run_blank: Option<bool> = None;
        for (index, c) in cleaned.char_indices() {
            let blank = c.is_whitespace();
            if let Some(kind) = run_blank.filter(|kind| *kind != blank) {
                push_piece(run_start, cleaned.get(run_start..index).unwrap_or(""), kind);
                run_start = index;
            }
            run_blank = Some(blank);
        }
        if let Some(kind) = run_blank {
            push_piece(run_start, cleaned.get(run_start..).unwrap_or(""), kind);
        }
    }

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

    fn flush_leaf(&mut self, end: usize) {
        let leaf = std::mem::replace(&mut self.leaf, ActiveLeaf::None);
        match leaf {
            ActiveLeaf::None => {}
            ActiveLeaf::Text { kind, atoms } => {
                if !atoms.is_empty() {
                    let fresh = self.is_fresh(kind == TextKind::Paragraph);
                    let (first, rest) = self.take_prefix();
                    let cuttable = kind == TextKind::Paragraph && self.containers.is_empty();
                    let rows_before = self.rows.len();
                    self.layout(&atoms, &first, &rest, fresh, cuttable);
                    if kind == TextKind::Heading
                        && let Some(row) =
                            self.rows.get_mut(rows_before..).and_then(<[Row]>::last_mut)
                    {
                        row.src_end = Some(end);
                    }
                }
            }
            ActiveLeaf::Code { info, lines } => self.layout_code(&info, lines),
        }
    }

    fn is_fresh(&self, is_paragraph: bool) -> bool {
        if self.cont.is_some() || self.quote_depth > 0 {
            return false;
        }
        match self.containers.as_slice() {
            [] => true,
            [item] => is_paragraph && !item.used,
            _ => false,
        }
    }

    fn layout_code(&mut self, code_info: &str, lines: Vec<CodeLine>) {
        if lines.is_empty() {
            return;
        }
        let fresh = self.is_fresh(false);
        let cuttable = self.containers.is_empty() && self.cont.is_none();
        let leaf = self.next_leaf();
        let first_row = self.rows.len();
        let (first, rest) = self.take_prefix();
        let resumed = self.code_resume.take();
        let (lang, mut hl_state, header_label) = match resumed {
            Some(res) => (res.lang, res.state, None),
            None => (
                Lang::from_info(code_info),
                HlState::Normal,
                Lang::label(code_info).map(clean),
            ),
        };
        let gutter = Line::styled("▏ ", self.palette.on(Role::Dim, Tint::Code));
        let mut prefix = first;
        prefix.append(&gutter);
        let mut rest_prefix = rest;
        rest_prefix.append(&gutter);
        let avail = self.width.saturating_sub(prefix.width()).max(1);
        let label = header_label.filter(|l| !l.is_empty());
        if let (CodeHeader::Drawn, Some(label)) = (self.header, label) {
            let mut header = Line::new();
            for span in prefix.spans() {
                let s = if span.text() == "▏ " {
                    self.palette.on(Role::Accent, Tint::Code)
                } else {
                    span.style()
                };
                header.push(Span::known(span.text().to_owned(), s));
            }
            let tag = prefix_within(&label, avail);
            header.push_text(tag, self.palette.on(Role::Dim, Tint::Code).bold());
            let tag_w = display_width(tag);
            let rule_room = avail.saturating_sub(tag_w + 1);
            if rule_room > 0 {
                header.push_known(" ".to_owned(), self.palette.surface_style(Tint::Code));
                header.push_known(
                    "─".repeat(usize::from(rule_room)),
                    self.palette.on(Role::Faint, Tint::Code),
                );
            }
            let header = header.with_row_tint(Tint::Code, self.palette);
            let row_fresh = fresh && self.rows.len() == first_row;
            self.rows.push(Row {
                line: header,
                src_end: None,
                rest: rest_prefix.clone(),
                code: Some(CodeResume {
                    lang,
                    state: hl_state,
                }),
                leaf,
                fresh: row_fresh,
                next_item: self.item_after(),
            });
        }
        for code in lines {
            let (runs, next_state) = highlight_line(&code.text, lang, hl_state);
            let wrapped = wrap_highlighted(&runs, avail, self.palette);
            let sub_count = wrapped.len();
            for (sub_idx, content) in wrapped.into_iter().enumerate() {
                let mut line = prefix.clone();
                line.append(&content);
                let line = line.with_row_tint(Tint::Code, self.palette);
                let is_last_sub = sub_idx + 1 == sub_count;
                let src_end =
                    (code.exact && cuttable && is_last_sub).then_some(code.start + code.raw_len);
                let row_fresh = fresh && self.rows.len() == first_row;
                self.rows.push(Row {
                    line,
                    src_end,
                    rest: rest_prefix.clone(),
                    code: Some(CodeResume {
                        lang,
                        state: if is_last_sub { next_state } else { hl_state },
                    }),
                    leaf,
                    fresh: row_fresh,
                    next_item: self.item_after(),
                });
            }
            hl_state = next_state;
        }
        if let Some(last) = self.rows.get_mut(first_row..).and_then(<[Row]>::last_mut) {
            last.src_end = None;
        }
    }

    fn layout_table(&mut self, table: &TableState, end: usize) {
        let ncols = table
            .header
            .len()
            .max(table.body.iter().map(Vec::len).max().unwrap_or(0));
        if ncols == 0 {
            return;
        }
        let fresh = self.containers.is_empty() && self.cont.is_none();
        let leaf = self.next_leaf();
        let first_row = self.rows.len();
        let (first, rest) = self.take_prefix();
        let avail = self.width.saturating_sub(first.width()).max(1);
        let gap: u16 = 2;
        let total_gaps = u16::try_from(ncols.saturating_sub(1))
            .unwrap_or(u16::MAX)
            .saturating_mul(gap);
        let min_table = u16::try_from(ncols)
            .unwrap_or(u16::MAX)
            .saturating_mul(4)
            .saturating_add(total_gaps);
        let next_item = self.item_after();
        let mut push_table_row = |content: Line, is_last: bool| {
            let is_first = self.rows.len() == first_row;
            let mut line = if is_first {
                first.clone()
            } else {
                rest.clone()
            };
            line.append(&content);
            self.rows.push(Row {
                line,
                src_end: is_last.then_some(end),
                rest: rest.clone(),
                code: None,
                leaf,
                fresh: fresh && is_first,
                next_item,
            });
        };

        if ncols > 1 && avail < min_table {
            let mut push_wrapped = |content: &Line, is_last: bool| {
                let lines = wrap_cell_line(content, avail);
                let count = lines.len();
                for (at, line) in lines.into_iter().enumerate() {
                    push_table_row(line, is_last && at + 1 == count);
                }
            };
            let total_records = table.body.len();
            for (r_idx, record) in table.body.iter().enumerate() {
                if r_idx > 0 {
                    let rule = "─".repeat(usize::from(avail.min(24)));
                    push_wrapped(&Line::styled(&rule, self.palette.style(Role::Faint)), false);
                }
                for c in 0..ncols {
                    let mut card = Line::new();
                    if let Some(h) = table.header.get(c)
                        && !h.is_empty()
                    {
                        card.push_text(&h.plain(), self.palette.style(Role::Dim).bold());
                        card.push_text(": ", self.palette.style(Role::Faint));
                    }
                    if let Some(val) = record.get(c) {
                        card.append(val);
                    }
                    let is_last = r_idx + 1 == total_records && c + 1 == ncols;
                    push_wrapped(&card, is_last);
                }
            }
            if total_records == 0 {
                for (c, h) in table.header.iter().enumerate() {
                    push_wrapped(
                        &Line::styled(&h.plain(), self.palette.style(Role::Text).bold()),
                        c + 1 == table.header.len(),
                    );
                }
            }
            return;
        }

        let col_widths = fit_table_columns(table, ncols, avail.saturating_sub(total_gaps).max(1));
        let table_width = col_widths
            .iter()
            .copied()
            .fold(total_gaps, u16::saturating_add)
            .min(avail);

        if !table.header.is_empty() {
            let bold_header: Vec<Line> = table.header.iter().map(bold_line).collect();
            let head_lines = format_table_row(&bold_header, &col_widths, &table.alignments);
            let head_last = table.body.is_empty();
            for (i, line) in head_lines.iter().enumerate() {
                push_table_row(line.clone(), head_last && i + 1 == head_lines.len());
            }
            if !table.body.is_empty() {
                let rule = "─".repeat(usize::from(table_width));
                push_table_row(Line::styled(&rule, self.palette.style(Role::Faint)), false);
            }
        }
        let body_len = table.body.len();
        for (r_idx, record) in table.body.iter().enumerate() {
            let sub_lines = format_table_row(record, &col_widths, &table.alignments);
            let sub_len = sub_lines.len();
            for (s_idx, line) in sub_lines.into_iter().enumerate() {
                push_table_row(line, r_idx + 1 == body_len && s_idx + 1 == sub_len);
            }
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
            next_item: self.item_after(),
            ids: Vec::new(),
            head: None,
            tail: 0,
            in_address: false,
        };
        let mut i = 0usize;
        while let Some(atom) = atoms.get(i) {
            match atom.kind {
                AtomKind::Space => {
                    if wrap.has_text {
                        wrap.space = Some((atom.style, atom.href.clone()));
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
                    let unit = atoms.get(i..unit_end).unwrap_or(&[]);
                    let unit_width = unit
                        .iter()
                        .fold(0u16, |sum, a| sum.saturating_add(display_width(&a.text)));
                    let gap = u16::from(wrap.space.is_some());
                    if wrap.has_text
                        && wrap.used.saturating_add(gap).saturating_add(unit_width) > width
                    {
                        wrap.finish();
                    }
                    if unit.iter().any(|atom| link::may_hold_address(&atom.text)) {
                        wrap.unit_with_addresses(unit, &unit_addresses(unit));
                    } else {
                        for member in unit {
                            wrap.word(member);
                        }
                    }
                    i = unit_end;
                }
            }
        }
        wrap.end = atoms.last().map(|a| a.src_end);
        if wrap.has_text {
            wrap.finish();
        }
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

struct Wrap {
    width: u16,
    used: u16,
    line: Line,
    rest: Line,
    has_text: bool,
    space: Option<(Style, Option<Arc<str>>)>,
    rows: Vec<Row>,
    end: Option<usize>,
    leaf: u32,
    fresh: bool,
    next_item: Option<NextItem>,
    ids: Vec<(u32, u32)>,
    head: Option<u32>,
    tail: u32,
    in_address: bool,
}

impl Wrap {
    fn unit_with_addresses(&mut self, unit: &[Atom], found: &[link::Address]) {
        let mut at = 0;
        for atom in unit {
            let mut after = atom.text.len();
            for piece in link::pieces(&atom.text, at, found) {
                after -= piece.text.len();
                self.in_address = piece.is_open;
                self.word(&Atom {
                    kind: AtomKind::Word,
                    text: piece.text.to_owned(),
                    style: atom.style,
                    href: piece.url.or_else(|| atom.href.clone()),
                    src_start: atom.src_start,
                    src_end: if atom.exact {
                        atom.src_end - after
                    } else {
                        atom.src_end
                    },
                    exact: atom.exact,
                    is_text: atom.is_text,
                    inline: atom.inline,
                });
            }
            at += atom.text.len();
        }
        self.in_address = false;
    }

    fn finish(&mut self) {
        let line = std::mem::replace(&mut self.line, self.rest.clone());
        let fresh = self.fresh && self.rows.is_empty();
        self.rows.push(Row {
            line,
            // WHY: a row that ends inside an address is not final: what still arrives may belong to the address.
            src_end: self.end.filter(|_| !self.in_address),
            rest: self.rest.clone(),
            code: None,
            leaf: self.leaf,
            fresh,
            next_item: self.next_item,
        });
        self.ids.push((self.head.take().unwrap_or(0), self.tail));
        self.used = self.rest.width();
        self.has_text = false;
        self.space = None;
    }

    fn word(&mut self, atom: &Atom) {
        let mut remaining: &str = &atom.text;
        loop {
            if self.has_text
                && let Some((style, href)) = self.space.take()
                && self.used + 1 < self.width
            {
                self.line
                    .push(Span::known(" ".to_owned(), style).with_arc_href(href));
                self.used += 1;
            }
            self.space = None;
            let take = prefix_within(remaining, self.width.saturating_sub(self.used));
            if take.is_empty() && !remaining.is_empty() {
                if self.has_text {
                    self.finish();
                    continue;
                }
                // WHY: a single grapheme wider than a whole row: draw it anyway, alone.
                let one = remaining.graphemes(true).next().unwrap_or("");
                self.line
                    .push(Span::new(one, atom.style).with_arc_href(atom.href.clone()));
                self.head.get_or_insert(atom.inline);
                self.tail = atom.inline;
                self.has_text = true;
                remaining = remaining.get(one.len()..).unwrap_or("");
            } else {
                self.line
                    .push(Span::new(take, atom.style).with_arc_href(atom.href.clone()));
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
        }
        self.end = Some(atom.src_end);
    }
}

fn fit_table_columns(table: &TableState, ncols: usize, budget: u16) -> Vec<u16> {
    let mut col_widths = vec![1u16; ncols];
    for (c, cell) in table.header.iter().enumerate() {
        if let Some(w) = col_widths.get_mut(c) {
            *w = (*w).max(cell.width().min(budget));
        }
    }
    for record in &table.body {
        for (c, cell) in record.iter().enumerate() {
            if let Some(w) = col_widths.get_mut(c) {
                *w = (*w).max(cell.width().min(budget));
            }
        }
    }
    while col_widths.iter().copied().fold(0, u16::saturating_add) > budget {
        let Some((idx, &max_w)) = col_widths.iter().enumerate().max_by_key(|&(_, w)| *w) else {
            break;
        };
        if max_w <= 1 {
            break;
        }
        if let Some(slot) = col_widths.get_mut(idx) {
            *slot -= 1;
        }
    }
    col_widths
}

fn masked(out: &mut String, text: &str, is_link: bool) {
    if is_link {
        out.extend(std::iter::repeat_n(' ', text.len()));
    } else {
        out.push_str(text);
    }
}

// WHY: where the source has a marker between two parts (`pkg/__init__.py`), the text drawn is not the address written.
fn unit_addresses(unit: &[Atom]) -> Vec<link::Address> {
    let mut text = String::new();
    let mut breaks = Vec::new();
    let mut before: Option<&Atom> = None;
    for atom in unit {
        let is_joined = before.is_some_and(|before| {
            before.is_text && atom.is_text && before.src_end == atom.src_start
        });
        if !is_joined {
            breaks.push(text.len());
        }
        masked(&mut text, &atom.text, atom.href.is_some());
        before = Some(atom);
    }
    link::addresses(&text, &breaks)
}

fn with_addresses(cell: Line, breaks: &[usize]) -> Line {
    if !cell
        .spans()
        .iter()
        .any(|span| link::may_hold_address(span.text()))
    {
        return cell;
    }
    let mut text = String::new();
    for span in cell.spans() {
        masked(&mut text, span.text(), span.href().is_some());
    }
    let found = link::addresses(&text, breaks);
    let mut out = Line::new();
    let mut at = 0;
    for span in cell.spans() {
        for piece in link::pieces(span.text(), at, &found) {
            let href = piece.url.or_else(|| span.href_arc().cloned());
            out.push(Span::known(piece.text.to_owned(), span.style()).with_arc_href(href));
        }
        at += span.text().len();
    }
    out
}

fn bold_line(cell: &Line) -> Line {
    let mut out = Line::new();
    for span in cell.spans() {
        out.push(
            Span::known(span.text().to_owned(), span.style().bold())
                .with_arc_href(span.href_arc().cloned()),
        );
    }
    out
}

fn wrap_highlighted(runs: &[(&str, Role)], avail: u16, palette: Palette) -> Vec<Line> {
    if runs.is_empty() {
        return vec![Line::new()];
    }
    let mut rows = vec![Line::new()];
    let mut room = avail.max(1);
    for &(text, role) in runs {
        let style = palette.on(role, Tint::Code);
        let mut rest = text;
        while !rest.is_empty() {
            let mut take = prefix_within(rest, room);
            if take.is_empty() {
                if room < avail {
                    rows.push(Line::new());
                    room = avail.max(1);
                    continue;
                }
                take = rest.graphemes(true).next().unwrap_or("");
            }
            if let Some(row) = rows.last_mut() {
                row.push_known(take.to_owned(), style);
            }
            room = room.saturating_sub(display_width(take));
            rest = rest.get(take.len()..).unwrap_or("");
            if !rest.is_empty() && room == 0 {
                rows.push(Line::new());
                room = avail.max(1);
            }
        }
    }
    rows
}

struct CellRun<'a> {
    text: &'a str,
    style: Style,
    href: Option<&'a Arc<str>>,
}

impl CellRun<'_> {
    fn width(&self) -> u16 {
        display_width(self.text)
    }

    fn push_to(&self, row: &mut Line, take: &str) {
        row.push(Span::known(take.to_owned(), self.style).with_arc_href(self.href.cloned()));
    }
}

struct CellWrap<'a> {
    width: u16,
    rows: Vec<Line>,
    row: Line,
    room: u16,
    filled: bool,
    spaces: Vec<CellRun<'a>>,
    word: Vec<CellRun<'a>>,
}

impl<'a> CellWrap<'a> {
    fn new(width: u16) -> Self {
        Self {
            width,
            rows: Vec::new(),
            row: Line::new(),
            room: width,
            filled: false,
            spaces: Vec::new(),
            word: Vec::new(),
        }
    }

    fn word(&mut self, word: CellRun<'a>) {
        self.word.push(word);
    }

    fn space(&mut self, space: CellRun<'a>) {
        self.place_word();
        self.spaces.push(space);
    }

    fn break_row(&mut self) {
        self.rows.push(std::mem::take(&mut self.row));
        self.room = self.width;
        self.filled = false;
    }

    fn place_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        let cells = |runs: &[CellRun<'a>]| {
            runs.iter()
                .fold(0u16, |sum, run| sum.saturating_add(run.width()))
        };
        let need = cells(&self.spaces).saturating_add(cells(&self.word));
        if self.filled && self.room < need {
            self.break_row();
        }
        for space in std::mem::take(&mut self.spaces) {
            if self.filled {
                space.push_to(&mut self.row, space.text);
                self.room = self.room.saturating_sub(space.width());
            }
        }
        for run in std::mem::take(&mut self.word) {
            let mut rest = run.text;
            while !rest.is_empty() {
                let mut take = prefix_within(rest, self.room);
                if take.is_empty() {
                    if self.room < self.width {
                        self.break_row();
                        continue;
                    }
                    // WHY: a single grapheme wider than a whole row: draw it anyway, alone.
                    take = rest.graphemes(true).next().unwrap_or("");
                }
                run.push_to(&mut self.row, take);
                self.room = self.room.saturating_sub(display_width(take));
                rest = rest.get(take.len()..).unwrap_or("");
            }
        }
        self.filled = true;
    }

    fn finish(mut self) -> Vec<Line> {
        self.place_word();
        self.rows.push(self.row);
        self.rows
    }
}

fn wrap_cell_line(cell: &Line, width: u16) -> Vec<Line> {
    let width = width.max(1);
    if cell.is_empty() {
        return vec![Line::new()];
    }
    if cell.width() <= width {
        return vec![cell.clone()];
    }
    let mut wrap = CellWrap::new(width);
    for span in cell.spans() {
        for piece in span.text().split_inclusive(char::is_whitespace) {
            let run = |text| CellRun {
                text,
                style: span.style(),
                href: span.href_arc(),
            };
            let word = piece.trim_end_matches(char::is_whitespace);
            if !word.is_empty() {
                wrap.word(run(word));
            }
            if let Some(space) = piece.get(word.len()..).filter(|space| !space.is_empty()) {
                wrap.space(run(space));
            }
        }
    }
    wrap.finish()
}

fn format_table_row(cells: &[Line], col_widths: &[u16], alignments: &[Alignment]) -> Vec<Line> {
    let wrapped: Vec<Vec<Line>> = col_widths
        .iter()
        .enumerate()
        .map(|(c, &w)| {
            cells
                .get(c)
                .map_or_else(|| vec![Line::new()], |cell| wrap_cell_line(cell, w))
        })
        .collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    let ncols = col_widths.len();
    let mut out = Vec::with_capacity(height);
    for r in 0..height {
        let mut line = Line::new();
        for (c, &w) in col_widths.iter().enumerate() {
            if c > 0 {
                line.push_known("  ".to_owned(), Style::DEFAULT);
            }
            let empty = Line::new();
            let piece = wrapped.get(c).and_then(|col| col.get(r)).unwrap_or(&empty);
            let pad = w.saturating_sub(piece.width());
            let align = alignments.get(c).copied().unwrap_or(Alignment::None);
            let (left_pad, right_pad) = match align {
                Alignment::Right => (pad, 0),
                Alignment::Center => (pad / 2, pad - pad / 2),
                Alignment::Left | Alignment::None => (0, pad),
            };
            if left_pad > 0 {
                line.push_known(" ".repeat(usize::from(left_pad)), Style::DEFAULT);
            }
            line.append(piece);
            if c + 1 < ncols && right_pad > 0 {
                line.push_known(" ".repeat(usize::from(right_pad)), Style::DEFAULT);
            }
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(
        src: &str,
        width: u16,
        palette: Palette,
        cont: Option<&Line>,
        header: CodeHeader,
    ) -> Vec<Row> {
        render_with(src, width, palette, cont, None, None, header)
    }

    fn plain(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|row| row.line.plain()).collect()
    }
    use crate::style::{Depth, Theme};

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    fn rows(src: &str, width: u16) -> Vec<String> {
        plain(&render(src, width, palette(), None, CodeHeader::Drawn))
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
            ["▏ rust ─────────────", "▏ let a = 1;", "▏ ", "▏ let b = 2;",],
            "language header bar, then one row per source line with blank lines kept"
        );
        let plain_fence = rows("```\nlet a = 1;\n```", 20);
        assert_eq!(plain_fence, ["▏ let a = 1;"]);
        let styled = render(
            "```rust\nlet a = 1;\n```",
            20,
            palette(),
            None,
            CodeHeader::Drawn,
        );
        let code_line = &styled[1].line;
        assert!(
            code_line
                .spans()
                .iter()
                .any(|s| s.text() == "let" && s.style() == palette().on(Role::Keyword, Tint::Code)),
            "keyword `let` must carry Role::Keyword on Tint::Code: {code_line:?}"
        );
        assert!(
            code_line
                .spans()
                .iter()
                .any(|s| s.text() == "1" && s.style() == palette().on(Role::Number, Tint::Code)),
            "number `1` must carry Role::Number on Tint::Code: {code_line:?}"
        );
    }

    #[test]
    fn a_short_terminal_starts_a_code_block_with_its_first_line_of_code() {
        assert_eq!(
            (
                CodeHeader::at(CODE_HEADER_MIN_ROWS - 1),
                CodeHeader::at(CODE_HEADER_MIN_ROWS)
            ),
            (CodeHeader::Left, CodeHeader::Drawn),
            "the header comes at 13 rows and not at 12"
        );
        let src = "```rust\nlet a = 1;\n\nlet b = 2;\n```";
        let plain_rows = |header| {
            render(src, 20, palette(), None, header)
                .iter()
                .map(|row| row.line.plain())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            plain_rows(CodeHeader::Left),
            ["▏ let a = 1;", "▏ ", "▏ let b = 2;"],
            "no header: the first row is the first line of code, with the same left edge"
        );
        let drawn = plain_rows(CodeHeader::Drawn);
        assert_eq!(
            drawn.len(),
            plain_rows(CodeHeader::Left).len() + 1,
            "the header was exactly one more row"
        );
        assert_eq!(
            drawn[1..],
            plain_rows(CodeHeader::Left),
            "and the code rows are the same under it"
        );
        let left = render(src, 20, palette(), None, CodeHeader::Left);
        assert!(
            left[0].line.fill() == palette().tint(Tint::Code),
            "the first code row is on the code tint, as it was under the header"
        );
        assert!(
            left[0].code.is_some() && left[0].fresh,
            "the first code row carries the resume state and the freshness the header row carried"
        );
    }

    #[test]
    fn tables_render_aligned_hairline_columns_and_fold_on_narrow_widths() {
        let md = "| Model | Reuse | Speed |\n|---|---:|---:|\n| qwen | 94% | 142 tok/s |\n| llama | 88% | 64 tok/s |";
        let wide = rows(md, 60);
        assert_eq!(
            wide,
            [
                "Model  Reuse      Speed",
                "───────────────────────",
                "qwen     94%  142 tok/s",
                "llama    88%   64 tok/s",
            ],
            "hairline table aligns right-aligned columns cleanly with no trailing spaces"
        );
        let narrow = rows(md, 14);
        assert!(
            narrow.iter().all(|r| display_width(r) <= 14)
                && narrow.iter().any(|r| r.contains("Model: qwen")),
            "narrow table folds to readable stacked cards: {narrow:?}"
        );
        let long = rows(
            "| Step | What | Why |\n|---|---|---|\n| 1 | copy the old file aside | it is kept |",
            15,
        );
        assert!(
            long.iter().all(|r| display_width(r) <= 15),
            "within the width: {long:?}"
        );
        let words = long.join(" ");
        assert!(
            ["copy", "the", "old", "file", "aside", "kept"]
                .iter()
                .all(|word| words.contains(word)),
            "a stacked cell wraps and is not cut: {long:?}"
        );
    }

    fn cell_rows(cell: &Line, width: u16) -> Vec<String> {
        wrap_cell_line(cell, width)
            .iter()
            .map(Line::plain)
            .collect()
    }

    #[test]
    fn a_table_cell_wraps_at_its_spaces_and_cuts_only_a_word_wider_than_the_cell() {
        let cell = |text: &str| Line::styled(text, Style::DEFAULT);
        assert_eq!(
            cell_rows(&cell("never drew it yourself"), 8),
            ["never", "drew it", "yourself"],
            "a row breaks at the space before a word that would not fit it; a word is whole where it fits the cell"
        );
        assert_eq!(
            cell_rows(&cell("abcdefghij"), 4),
            ["abcd", "efgh", "ij"],
            "a word wider than the cell is cut by cells and goes on from the next row"
        );
        assert_eq!(
            cell_rows(&cell("it abcdefgh"), 4),
            ["it", "abcd", "efgh"],
            "a word wider than the cell starts a row of its own before it is cut"
        );
        assert_eq!(
            cell_rows(&cell("one two  three"), 7),
            ["one two", "three"],
            "the spaces before a word that moves to the next row are not drawn: no row ends or starts with one"
        );
    }

    #[test]
    fn a_table_cell_counts_cells_and_never_splits_a_wide_syllable() {
        let cell = |text: &str| Line::styled(text, Style::DEFAULT);
        assert_eq!(
            cell_rows(&cell("한글로 된 긴 문장입니다"), 7),
            ["한글로", "된 긴", "문장입", "니다"],
            "three syllables are six cells, so the next word does not fit the seventh; a word wider than the cell is cut between syllables"
        );
        assert_eq!(
            cell_rows(&cell("한글한글한"), 5),
            ["한글", "한글", "한"],
            "a syllable takes two cells and is never split to fill the fifth"
        );
        assert_eq!(
            cell_rows(&cell("ab한글"), 5),
            ["ab한", "글"],
            "six cells in four characters: counted in characters it would fit whole"
        );
        assert_eq!(
            cell_rows(&cell("ab한글"), 6),
            ["ab한글"],
            "six cells in eight bytes: counted in bytes it would be cut"
        );
        for (text, width) in [
            ("한글로 된 긴 문장입니다", 7),
            ("한글한글한", 5),
            ("ab한글", 5),
        ] {
            for row in cell_rows(&cell(text), width) {
                assert!(
                    display_width(&row) <= width,
                    "{text:?} at {width}: {row:?} is no wider than the cell"
                );
            }
        }
    }

    #[test]
    fn a_table_cell_with_inline_code_and_a_link_keeps_each_words_style_and_target_over_its_rows() {
        let code = palette().style(Role::Code);
        let mut cell = Line::styled("run ", Style::DEFAULT);
        cell.push_text("cargo test --workspace", code);
        cell.push_text(" now", Style::DEFAULT);
        let wrapped = wrap_cell_line(&cell, 12);
        assert_eq!(
            wrapped.iter().map(Line::plain).collect::<Vec<_>>(),
            ["run cargo", "test", "--workspace", "now"],
            "the words wrap at their spaces, inside the code and out of it"
        );
        let styled = |word: &str| {
            wrapped
                .iter()
                .flat_map(Line::spans)
                .find(|span| span.text() == word)
                .map(|span| (span.text(), span.style()))
        };
        for word in ["cargo", "test", "--workspace"] {
            assert_eq!(
                styled(word),
                Some((word, code)),
                "{word} is the code's on whatever row it lands"
            );
        }
        assert_eq!(
            styled("run"),
            Some(("run", Style::DEFAULT)),
            "the words around the code keep their style"
        );
        let link = Span::new("read the guide", palette().style(Role::Link))
            .with_href("https://example.com/guide");
        let wrapped = wrap_cell_line(&Line::from(link), 6);
        assert_eq!(
            wrapped.iter().map(Line::plain).collect::<Vec<_>>(),
            ["read", "the", "guide"],
            "a link's words wrap like any other"
        );
        assert!(
            wrapped
                .iter()
                .flat_map(Line::spans)
                .all(|span| span.href() == Some("https://example.com/guide")),
            "every word of a link keeps its target: {wrapped:?}"
        );
    }

    #[test]
    fn a_narrow_table_column_wraps_a_cells_words_instead_of_cutting_them() {
        let md = "| Key | Value |\n|---|---|\n| a | the quick brown fox jumps |\n| b | abcdefghijklmno |";
        assert_eq!(
            rows(md, 22),
            [
                "Key  Value",
                "──────────────────────",
                "a    the quick brown",
                "     fox jumps",
                "b    abcdefghijklmno",
            ],
            "the column is 17 cells: the sentence wraps at its spaces and no word is cut, and the 15-letter word is whole"
        );
    }

    #[test]
    fn a_link_to_a_file_and_an_image_carry_their_path_on_every_word_and_an_image_shows_it() {
        for (src, shown, href) in [
            (
                "see [the plan](docs/a.md:12)",
                "see the plan (docs/a.md:12)",
                "file:docs/a.md#L12",
            ),
            (
                "[song](</abs/my song.mp3>)",
                "song (/abs/my song.mp3)",
                "file:///abs/my%20song.mp3",
            ),
            (
                "![a chart](/abs/p.png)",
                "[image: a chart] (/abs/p.png)",
                "file:///abs/p.png",
            ),
        ] {
            let rendered = render(src, 80, palette(), None, CodeHeader::Drawn);
            assert_eq!(plain(&rendered), [shown], "{src}");
            let linked: String = rendered[0]
                .line
                .spans()
                .iter()
                .filter(|span| span.href() == Some(href))
                .map(crate::text::Span::text)
                .collect();
            assert_eq!(linked, shown.trim_start_matches("see "), "{src}");
        }
    }

    fn linked(rows: &[Row], href: &str) -> String {
        rows.iter()
            .flat_map(|row| row.line.spans())
            .filter(|span| span.href() == Some(href))
            .map(crate::text::Span::text)
            .collect()
    }

    #[test]
    fn links_and_images_inside_each_other_each_keep_their_own_destination() {
        let deep = render(
            "[![a ![b](/b.png) c](/a.png) home](https://e.com/)",
            90,
            palette(),
            None,
            CodeHeader::Drawn,
        );
        assert_eq!(
            plain(&deep),
            ["[image: a [image: b] (/b.png) c] (/a.png) home (https://e.com/)"]
        );
        assert_eq!(linked(&deep, "file:///b.png"), "[image: b] (/b.png)");
        assert_eq!(linked(&deep, "https://e.com/"), " home (https://e.com/)");
        let within = render(
            "![see [x](u.md) z](/p.png)",
            90,
            palette(),
            None,
            CodeHeader::Drawn,
        );
        assert_eq!(plain(&within), ["[image: see x (u.md) z] (/p.png)"]);
    }

    #[test]
    fn a_path_with_a_blank_is_whole_and_a_title_is_no_part_of_it() {
        for (src, shown) in [
            ("[song](/abs/my song.mp3)", "song (/abs/my song.mp3)"),
            ("[song](/abs/a.mp3 \"a title\")", "song (/abs/a.mp3)"),
            ("[song](/abs/a.mp3 'a title')", "song (/abs/a.mp3)"),
            ("[song](my song.mp3 \"a title\")", "song (my song.mp3)"),
            ("[s](don't.mp3 'a title')", "s (don't.mp3)"),
            ("[x](https://e.com (a title))", "x (https://e.com)"),
            ("[x](docs/a.md (a title))", "x (docs/a.md)"),
            ("[x](my file (1))", "x (my file (1))"),
            ("[x](Report (1))", "x (Report (1))"),
            ("[x](a.md (b) (c))", "x (a.md (b) (c))"),
            ("[r](report (1).pdf)", "r (report (1).pdf)"),
            ("[r](\"quoted\".md)", "r (\"quoted\".md)"),
        ] {
            let rendered = render(src, 80, palette(), None, CodeHeader::Drawn);
            assert_eq!(plain(&rendered), [shown], "{src}");
        }
        let blank = render("[s](/my s.mp3)", 80, palette(), None, CodeHeader::Drawn);
        assert_eq!(linked(&blank, "file:///my%20s.mp3"), "s (/my s.mp3)");
    }

    #[test]
    fn an_image_in_a_link_and_one_in_a_table_keep_their_place_and_their_own_paths() {
        let nested = render(
            "[![logo](/abs/l.png) home](https://example.com/)",
            80,
            palette(),
            None,
            CodeHeader::Drawn,
        );
        assert_eq!(
            plain(&nested),
            ["[image: logo] (/abs/l.png) home (https://example.com/)"]
        );
        let spans = nested[0].line.spans();
        assert!(
            spans
                .iter()
                .any(|span| span.text().contains("home")
                    && span.href() == Some("https://example.com/")),
            "the words after the image are the link's again: {spans:?}"
        );
        assert_eq!(
            linked(&nested, "file:///abs/l.png"),
            "[image: logo] (/abs/l.png)"
        );
        let table = render(
            "| a | b |\n|---|---|\n| ![p](/abs/p.png) | [`c`](/c.rs) |\n",
            60,
            palette(),
            None,
            CodeHeader::Drawn,
        );
        assert_eq!(
            linked(&table, "file:///abs/p.png"),
            "[image: p] (/abs/p.png)"
        );
        assert_eq!(linked(&table, "file:///c.rs"), "c (/c.rs)");
        let table = plain(&table);
        assert!(
            table
                .iter()
                .any(|row| row.contains("[image: p] (/abs/p.png)") && row.contains("c (/c.rs)")),
            "the image is in its cell: {table:?}"
        );
    }

    #[test]
    fn a_plain_address_is_a_link_on_every_row_it_wraps_to_in_text_in_code_and_in_a_table() {
        let url = "https://example.com/a_long/path_with/under_scores?b=1&c=2";
        for src in [
            format!("see {url}, then go on"),
            format!("- see `{url}`."),
            format!("**{url}**"),
            format!("| a | b |\n|---|---|\n| {url} | c |"),
            format!("see {}, then", url.replace('&', "&amp;")),
        ] {
            for width in [24, 90] {
                let rendered = render(&src, width, palette(), None, CodeHeader::Drawn);
                assert_eq!(linked(&rendered, url), url, "{src} at {width}");
            }
        }
    }

    #[test]
    fn an_escaped_character_of_an_address_is_the_character_in_its_link() {
        let rendered = render(
            r"https://e.com/a\_b",
            80,
            palette(),
            None,
            CodeHeader::Drawn,
        );
        assert_eq!(linked(&rendered, "https://e.com/a_b"), "https://e.com/a_b");
    }

    #[test]
    fn text_that_only_looks_like_an_address_or_stands_in_a_code_block_is_drawn_as_before() {
        for src in [
            "see https://e.com/{id} and http",
            "https://e.com/pkg/__init__.py",
            "| a |\n|---|\n| https://e.com/pkg/__init__.py |",
            "https://e.com/a*b*c",
            "```\nhttps://e.com\n```",
            "[bad](vscode://a/https://e.com)",
        ] {
            let rendered = render(src, 80, palette(), None, CodeHeader::Drawn);
            assert!(
                rendered
                    .iter()
                    .flat_map(|row| row.line.spans())
                    .all(|span| span.href().is_none()),
                "{src}"
            );
        }
    }

    #[test]
    fn links_attach_osc8_href_on_label_and_drop_unsafe_schemes() {
        let rendered = render(
            "see [tongs](https://example.com/tongs) and [bad](javascript:alert(1))",
            80,
            palette(),
            None,
            CodeHeader::Drawn,
        );
        let spans = rendered[0].line.spans();
        assert!(
            spans
                .iter()
                .any(|s| s.text() == "tongs" && s.href() == Some("https://example.com/tongs")),
            "safe link label carries OSC 8 href: {spans:?}"
        );
        assert!(
            spans
                .iter()
                .all(|s| s.href() != Some("javascript:alert(1)")),
            "unsafe javascript: scheme must never carry an href: {spans:?}"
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
        let styled = render("`c`", 10, palette(), None, CodeHeader::Drawn);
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
            render(src, 20, palette(), None, CodeHeader::Drawn)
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
        let out = render(src, 11, palette(), None, CodeHeader::Drawn);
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
        let out = plain(&render(
            "rest of the item text",
            14,
            palette(),
            Some(&cont),
            CodeHeader::Drawn,
        ));
        assert_eq!(
            out,
            ["  rest of the", "  item text"],
            "a continued list item keeps its hanging indent"
        );
    }

    fn describe_styled(src: &str) -> String {
        use std::fmt::Write as _;

        use crate::style::{Attrs, Depth, Theme};
        let pal = Palette::new(Theme::Dark, Depth::TrueColor);
        let code_fg = pal.style(Role::Code).fg;
        let link_fg = pal.style(Role::Link).fg;
        let rendered = render(src, 80, pal, None, CodeHeader::Drawn);
        let mut out_rows = Vec::with_capacity(rendered.len());
        for row in &rendered {
            let mut text_buf = String::new();
            for span in row.line.spans() {
                let mut tags = String::new();
                let st = span.style();
                if st.attrs.contains(Attrs::BOLD) {
                    tags.push('B');
                }
                if st.attrs.contains(Attrs::ITALIC) {
                    tags.push('I');
                }
                if st.attrs.contains(Attrs::UNDERLINE) {
                    tags.push('U');
                }
                if st.attrs.contains(Attrs::DIM) {
                    tags.push('D');
                }
                if st.fg == code_fg {
                    tags.push('C');
                }
                if st.fg == link_fg {
                    tags.push('L');
                }
                if tags.is_empty() {
                    text_buf.push_str(span.text());
                } else {
                    write!(text_buf, "<{tags}>{}</{tags}>", span.text()).ok();
                }
            }
            out_rows.push(text_buf);
        }
        out_rows.join("\n")
    }

    const PULLDOWN_CMARK_770D4C4_CORPUS: &[(&str, &str, &str)] = &[
        (
            "em_strong_nested_1",
            "*a **b** c*",
            "<I>a</I><I> </I><BI>b</BI><I> </I><I>c</I>",
        ),
        (
            "em_strong_nested_2",
            "**a *b* c**",
            "<B>a</B><B> </B><BI>b</BI><B> </B><B>c</B>",
        ),
        (
            "em_strong_triple",
            "***bold italic***",
            "<BI>bold</BI><BI> </BI><BI>italic</BI>",
        ),
        (
            "em_strong_suffix_1",
            "*a **b***",
            "<I>a</I><I> </I><BI>b</BI>",
        ),
        (
            "em_strong_suffix_2",
            "**a *b***",
            "<B>a</B><B> </B><BI>b</BI>",
        ),
        (
            "em_strong_prefix_1",
            "***a** b*",
            "<BI>a</BI><I> </I><I>b</I>",
        ),
        (
            "em_strong_prefix_2",
            "***a* b**",
            "<BI>a</BI><B> </B><B>b</B>",
        ),
        (
            "em_underscore_nested",
            "_a __b__ c_ and __x _y_ z__",
            "<I>a</I><I> </I><BI>b</BI><I> </I><I>c</I> and <B>x</B><B> </B><BI>y</BI><B> </B><B>z</B>",
        ),
        (
            "em_intraword_underscore",
            "foo_bar_baz and a_b_c",
            "foo_bar_baz and a_b_c",
        ),
        (
            "em_mixed_delims",
            "*a _b_ c* and _a **b** c_",
            "<I>a</I><I> </I><I>b</I><I> </I><I>c</I> and <I>a</I><I> </I><BI>b</BI><I> </I><I>c</I>",
        ),
        (
            "em_unmatched",
            "*a **b** and **c *d*",
            "*a <B>b</B> and **c <I>d</I>",
        ),
        (
            "em_spaces_not_em",
            "a * b * c and a ** b ** c",
            "a * b * c and a ** b ** c",
        ),
        (
            "em_code_inside",
            "*a `**not bold**` b*",
            "<I>a</I><I> </I><CL>**not</CL><CL> </CL><CL>bold**</CL><I> </I><I>b</I>",
        ),
        (
            "strike_plain",
            "~~removed~~ and ~~a **bold** b~~",
            "<D>removed</D> and <D>a</D><D> </D><BD>bold</BD><D> </D><D>b</D>",
        ),
        (
            "entities_latin1",
            "caf&eacute; &uuml;ber na&iuml;ve &ntilde; &ccedil; &szlig; &aring; &oslash; &aelig;",
            "caf\u{00E9} \u{00FC}ber na\u{00EF}ve \u{00F1} \u{00E7} \u{00DF} \u{00E5} \u{00F8} \u{00E6}",
        ),
        (
            "entities_xml_ws",
            "&amp; &lt; &gt; &quot; &apos; a&nbsp;b",
            "& < > \" ' a b",
        ),
        (
            "entities_math_greek",
            "&alpha; + &beta; &le; &gamma; &rarr; &infin; &ne; &plusmn; &times; &divide;",
            "\u{03B1} + \u{03B2} \u{2264} \u{03B3} \u{2192} \u{221E} \u{2260} \u{00B1} \u{00D7} \u{00F7}",
        ),
        (
            "entities_punct_curr",
            "&mdash; &ndash; &hellip; &lsquo;hi&rsquo; &ldquo;yo&rdquo; &copy; &reg; &trade; &euro; &pound; &yen;",
            "\u{2014} \u{2013} \u{2026} \u{2018}hi\u{2019} \u{201C}yo\u{201D} \u{00A9} \u{00AE} \u{2122} \u{20AC} \u{00A3} \u{00A5}",
        ),
        (
            "entities_numeric",
            "&#65; &#x42; &#x1F525; &#0;",
            "A B \u{1F525} \u{FFFD}",
        ),
        (
            "list_para_2024_no_interrupt",
            "the year\n2024. was good",
            "the year 2024. was good",
        ),
        (
            "list_para_2024_after_blank",
            "the year\n\n2024. was good",
            "the year\n2024. was good",
        ),
        (
            "list_para_1_dot_interrupt",
            "intro\n1. first\n2. second",
            "intro\n1. first\n2. second",
        ),
        (
            "list_para_1_paren_interrupt",
            "intro\n1) first\n2) second",
            "intro\n1. first\n2. second",
        ),
        ("list_para_empty_1_no_interrupt", "intro\n1.", "intro 1."),
        (
            "list_para_empty_dash_no_interrupt",
            "intro\n-",
            "<B>intro</B>",
        ),
        (
            "list_para_bullet_interrupt",
            "intro\n- alpha\n- beta",
            "intro\n\u{2022} alpha\n\u{2022} beta",
        ),
        (
            "list_nested_ordered",
            "1. one\n   - nested\n2. two",
            "1. one\n   \u{25E6} nested\n2. two",
        ),
        (
            "list_task",
            "- [ ] open\n- [x] done",
            "\u{2022} \u{2610} open\n\u{2022} \u{2611} done",
        ),
        (
            "blockquote_nested",
            "> outer\n> > inner **bold**",
            "\u{258E} <I>outer</I>\n\u{258E} \u{258E} <I>inner</I><I> </I><BI>bold</BI>",
        ),
        (
            "table_aligned",
            "| L | C | R |\n|:---|:---:|---:|\n| *a* | `b\\|` | &eacute; |",
            "<B>L</B>  <B>C</B>   <B>R</B>\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n<I>a</I>  <CL>b|</CL>  \u{00E9}",
        ),
        (
            "links_and_escapes",
            "[**bold** link](https://example.com) and <https://example.org> and \\*lit\\*",
            "<BUCL>bold</BUCL><UCL> </UCL><UCL>link</UCL> (https://example.com) and <UCL>https://example.org</UCL> (https://example.org)\nand *lit*",
        ),
        (
            "code_span_nested_bt",
            "`` `backtick` `` and `plain`",
            "<CL>`backtick`</CL> and <CL>plain</CL>",
        ),
        (
            "fenced_rust",
            "```rust\nfn f() -> i32 { 1 }\n```",
            "\u{258F} <B>rust</B> \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n\u{258F} fn <CL>f</CL>() -> i32 { 1 }",
        ),
    ];

    #[test]
    fn parser_matches_pulldown_cmark_770d4c4_corpus() {
        for &(name, src, expected) in PULLDOWN_CMARK_770D4C4_CORPUS {
            let actual = describe_styled(src);
            assert_eq!(
                actual, expected,
                "markdown corpus case `{name}` diverged from 770d4c4 pulldown-cmark baseline"
            );
        }
    }
}
