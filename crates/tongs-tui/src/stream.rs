//! A streaming message: text arrives in any chunking, rows become final as soon as they cannot change, and rows that
//! are final leave for the scrollback. What stays is the live tail.
//!
//! The rule that makes it safe: a block ends at a blank line outside a code fence, and rendering the blocks one by one
//! gives the same rows as rendering the whole message (`markdown::split_chunks`). When the block still open grows past
//! the live budget, its first rows are committed too, cut at a place in the source the rows record, and the rest of the
//! block carries on with the same hanging indent. Either way a committed row is never rewritten, and the committed
//! rows are the same whatever the chunking of the stream was.

use std::mem;

use crate::markdown::{CodeHeader, CodeResume, Row, fence_at, render, render_with, split_chunks};
use crate::style::Palette;
use crate::text::Line;

/// How much room a rendering has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    /// Columns.
    pub(crate) width: u16,
    /// The terminal's rows: a code block's language header row is drawn from [`crate::layout::CODE_HEADER_MIN_ROWS`].
    pub(crate) rows: u16,
    /// Rows the live tail may take.
    pub(crate) budget: u16,
    /// Colours.
    pub(crate) palette: Palette,
}

/// The text of one assistant message that has not ended.
#[derive(Debug, Default)]
pub(crate) struct Stream {
    /// The source of the open block (after anything already committed).
    open: String,
    /// What of the message reached the scrollback: what the open block's source and the next rows follow from.
    committed: Committed,
    /// Explicit layout cache state of the open block's live tail.
    tail: TailState,
}

/// Whether the open block's live tail matches a settled [`Layout`] or has unlaid-out deltas pending.
#[derive(Debug)]
enum TailState {
    /// New text arrived or layout has never run; retains the last shown tail until `relayout` / `finish`.
    Dirty(Tail),
    /// Laid out for `layout`; `relayout` with the same `layout` is an O(1) no-op.
    Settled { layout: Layout, tail: Tail },
}

impl Default for TailState {
    fn default() -> TailState {
        TailState::Dirty(Tail::default())
    }
}

impl TailState {
    fn tail(&self) -> &Tail {
        match self {
            TailState::Dirty(tail) | TailState::Settled { tail, .. } => tail,
        }
    }

    fn into_tail(self) -> Tail {
        match self {
            TailState::Dirty(tail) | TailState::Settled { tail, .. } => tail,
        }
    }

    fn is_settled_for(&self, layout: Layout) -> bool {
        matches!(self, TailState::Settled { layout: settled, .. } if *settled == layout)
    }

    fn mark_dirty(&mut self) {
        let tail = mem::take(self).into_tail();
        *self = TailState::Dirty(tail);
    }
}

/// What of a message has reached the scrollback, which decides how the rows still to come follow it.
#[derive(Debug, Default)]
enum Committed {
    /// Nothing: the next rows are the message's first.
    #[default]
    Nothing,
    /// Whole blocks, the last of them ended: the next rows get a blank row before them.
    Blocks,
    /// The first rows of the block now open, and where its source was cut: the next rows follow with no blank row.
    Part(Resume),
}

/// How the source of the block now open carries on after the rows before the cut were committed.
#[derive(Debug)]
enum Resume {
    /// Rows of a paragraph went: the rest hangs under the same indent.
    Hang(Line),
    /// Rows of a code block went: the rest is inside the same fence, whose opening line is not in the source, so
    /// rendering puts one back and continues syntax highlighting from `code` without repeating the header.
    Fence {
        /// The fence's character.
        mark: char,
        /// How many of them open it.
        run: usize,
        /// The fence's language and post-line highlighter state.
        code: CodeResume,
    },
    /// The cut fell where a block begins that parses the same on its own (a list item, the code block after its
    /// paragraph): the rest is rendered afresh.
    Block,
}

impl Committed {
    /// Whether a row committed now gets a blank row before it: a block ended and the next one starts.
    fn blank_before(&self) -> bool {
        match self {
            Committed::Blocks => true,
            Committed::Nothing | Committed::Part(_) => false,
        }
    }

    /// The fence the open block's source begins inside, if its cut fell in a code block.
    fn fence(&self) -> Option<(char, usize)> {
        match self {
            Committed::Part(Resume::Fence { mark, run, .. }) => Some((*mark, *run)),
            Committed::Nothing
            | Committed::Blocks
            | Committed::Part(Resume::Hang(_) | Resume::Block) => None,
        }
    }

    /// The block open ended (a blank line closed it outside a fence) and its last rows were committed: a block that was
    /// cut is whole blocks in the scrollback now, and with nothing committed there is still nothing.
    fn ended(self) -> Committed {
        match self {
            Committed::Nothing => Committed::Nothing,
            Committed::Blocks | Committed::Part(_) => Committed::Blocks,
        }
    }
}

/// The open block's rows, and how the screen shows them.
#[derive(Debug)]
enum Tail {
    /// As rendered.
    Plain(Vec<Row>),
    /// An inline marker whose other half has not arrived is in the source: `shown` is the same text drawn with the
    /// marker hidden. The cut logic reads `rows`, the source as it is.
    Masked { rows: Vec<Row>, shown: Vec<Row> },
}

impl Default for Tail {
    fn default() -> Tail {
        Tail::Plain(Vec::new())
    }
}

impl Tail {
    fn rows(&self) -> &[Row] {
        match self {
            Tail::Plain(rows) | Tail::Masked { rows, .. } => rows,
        }
    }

    fn into_rows(self) -> Vec<Row> {
        match self {
            Tail::Plain(rows) | Tail::Masked { rows, .. } => rows,
        }
    }
}

/// Where the open block's source can be cut, and how the rest of it carries on.
struct Cut {
    /// The source offset the first rows end at.
    at: usize,
    resume: Resume,
}

/// Whether text that begins a row could be read as the start of another block (a list item, a heading, a quote, a
/// fence, an HTML block, a definition, a table, a rule): a paragraph is never cut before such text.
fn starts_block(rest: &str) -> bool {
    rest.chars()
        .next()
        .is_none_or(|c| c.is_ascii_digit() || "#>-+*=_~`<|[ \t".contains(c))
}

/// Whether rows of a paragraph show a character that may be part of inline markup whose other half has not arrived (an
/// unclosed `**` renders as two asterisks until the closing pair comes): such rows are not committed, because the
/// one-shot rendering of the finished text would draw them differently.
fn shows_open_markup(text: &str) -> bool {
    let mut prev: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let hit = match c {
            '*' | '`' | '[' | ']' | '~' | '<' | '\\' | '&' => true,
            '_' => {
                let before = prev.is_some_and(char::is_alphanumeric);
                let after = chars.peek().copied().is_some_and(char::is_alphanumeric);
                !(before && after)
            }
            _ => false,
        };
        if hit {
            return true;
        }
        prev = Some(c);
    }
    false
}

/// `src` with the markers of inline markup that has not closed taken out: an unmatched backtick run and the emphasis
/// runs (`*`, `**`, `_`, `__`) that open and do not close. `None` when nothing is open. Code spans are skipped whole; a
/// fenced block is left alone (its text is literal). Display only: the cut logic reads the source as it is.
fn hide_open_markers(src: &str) -> Option<String> {
    let lead = src.trim_start_matches([' ', '\n']);
    if lead.starts_with("```") || lead.starts_with("~~~") {
        return None;
    }
    let bytes = src.as_bytes();
    let mut cut: Vec<(usize, usize)> = Vec::new();
    // Emphasis openers waiting for a closer: (marker, run start, run end).
    let mut open: Vec<(u8, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'\\' {
            i += 2;
            continue;
        }
        let run_end = |at: usize, of: u8| {
            let mut end = at;
            while bytes.get(end) == Some(&of) {
                end += 1;
            }
            end
        };
        if b == b'`' {
            let end = run_end(i, b'`');
            let len = end - i;
            // The closer is the next run of exactly the same length.
            let mut j = end;
            let mut closed = None;
            while j < bytes.len() {
                if bytes.get(j) == Some(&b'`') {
                    let k = run_end(j, b'`');
                    if k - j == len {
                        closed = Some(k);
                        break;
                    }
                    j = k;
                } else {
                    j += 1;
                }
            }
            if let Some(after) = closed {
                i = after;
                continue;
            }
            // An open code span: hide its backticks; what follows is literal, so nothing after it opens emphasis.
            cut.push((i, end));
            break;
        }
        if b == b'*' || b == b'_' {
            let end = run_end(i, b);
            let before = src.get(..i).and_then(|t| t.chars().next_back());
            let after = src.get(end..).and_then(|t| t.chars().next());
            let left = after.is_some_and(|c| !c.is_whitespace());
            let right = before.is_some_and(|c| !c.is_whitespace());
            let intraword = before.is_some_and(char::is_alphanumeric)
                && after.is_some_and(char::is_alphanumeric);
            if !(b == b'_' && intraword) {
                if right && let Some(pos) = open.iter().rposition(|(m, _, _)| *m == b) {
                    open.truncate(pos);
                } else if left {
                    open.push((b, i, end));
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    cut.extend(open.iter().map(|(_, start, end)| (*start, *end)));
    if cut.is_empty() {
        return None;
    }
    crate::sort::ord(&mut cut);
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for (start, end) in cut {
        out.push_str(src.get(at..start).unwrap_or(""));
        at = end;
    }
    out.push_str(src.get(at..).unwrap_or(""));
    Some(out)
}

impl Stream {
    /// The live tail as the screen shows it: an inline marker whose other half has not arrived (`**`, a backtick)
    /// is hidden, so the text after it reads plain until the closer comes. Such rows are never committed while they
    /// show open markup, so what reaches the scrollback is the one-shot rendering either way.
    pub(crate) fn shown(&self) -> &[Row] {
        match self.tail.tail() {
            Tail::Plain(rows) => rows,
            Tail::Masked { shown, .. } => shown,
        }
    }

    /// Whether a blank row separates the live tail from what was committed before it: the row the tail will have in
    /// the scrollback, shown while it is still live so that committing it moves nothing.
    pub(crate) fn lead_blank(&self) -> bool {
        self.committed.blank_before() && !self.tail.tail().rows().is_empty()
    }

    /// Whether nothing is open or committed in this message yet.
    pub(crate) fn is_empty(&self) -> bool {
        self.open.is_empty() && matches!(self.committed, Committed::Nothing)
    }

    /// Whether new text arrived that has not yet been settled into `tail`.
    pub(crate) fn is_dirty(&self) -> bool {
        matches!(self.tail, TailState::Dirty(_)) && !self.open.is_empty()
    }

    /// Whether any visible row is shown, or would be once settled: used by the status rule to decide where the ember
    /// sits when a caller inspects `view` directly after `reduce` without calling `commit` first.
    pub(crate) fn has_shown(&self) -> bool {
        if !self.shown().is_empty() {
            return true;
        }
        if !self.is_dirty() {
            return false;
        }
        !self.open.trim().is_empty()
    }

    /// Appends streaming text without running markdown layout yet; [`Stream::relayout`] or [`Stream::finish`] settles
    /// all buffered deltas together once per frame.
    pub(crate) fn push_delta(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.open.push_str(text);
        self.tail.mark_dirty();
    }

    /// Read-only preview of the live tail when `is_dirty()` is true (only reached if a caller calls `view` directly
    /// without calling `commit` first; `Ui::render` always commits first so `is_dirty()` is false there).
    pub(crate) fn preview_tail(&self, layout: Layout) -> (bool, Vec<Row>) {
        let mut copy = Stream {
            open: self.open.clone(),
            committed: match &self.committed {
                Committed::Nothing => Committed::Nothing,
                Committed::Blocks => Committed::Blocks,
                Committed::Part(Resume::Hang(line)) => Committed::Part(Resume::Hang(line.clone())),
                Committed::Part(Resume::Fence { mark, run, code }) => {
                    Committed::Part(Resume::Fence {
                        mark: *mark,
                        run: *run,
                        code: *code,
                    })
                }
                Committed::Part(Resume::Block) => Committed::Part(Resume::Block),
            },
            tail: TailState::default(),
        };
        drop(copy.settle(layout));
        let lead = copy.lead_blank();
        let rows = match copy.tail.into_tail() {
            Tail::Plain(rows) => rows,
            Tail::Masked { shown, .. } => shown,
        };
        (lead, rows)
    }

    /// Re-lays out the open block when text arrived or the layout changed, and returns the lines that became final.
    pub(crate) fn relayout(&mut self, layout: Layout) -> Vec<Line> {
        if self.open.is_empty() && self.tail.tail().rows().is_empty() {
            let tail = mem::take(&mut self.tail).into_tail();
            self.tail = TailState::Settled { layout, tail };
            return Vec::new();
        }
        if self.tail.is_settled_for(layout) {
            return Vec::new();
        }
        self.settle(layout)
    }

    /// The message ended: every row is final. Returns them and empties the stream.
    pub(crate) fn finish(&mut self, layout: Layout) -> Vec<Line> {
        let mut out = if self.tail.is_settled_for(layout) {
            Vec::new()
        } else {
            self.settle(layout)
        };
        let rows = mem::take(&mut self.tail).into_tail().into_rows();
        self.append(&mut out, rows.into_iter().map(|row| row.line));
        *self = Stream::default();
        out
    }

    /// Commits `rows` to `out`, a blank row first when a block ended before them.
    fn append(&mut self, out: &mut Vec<Line>, rows: impl Iterator<Item = Line>) {
        let mut rows = rows.peekable();
        if rows.peek().is_none() {
            return;
        }
        if self.committed.blank_before() {
            out.push(Line::new());
        }
        out.extend(rows);
        self.committed = Committed::Blocks;
    }

    fn render_open(&self, src: &str, layout: Layout) -> Vec<Row> {
        match &self.committed {
            Committed::Part(Resume::Fence { mark, run, code }) => {
                let opener = format!("{}\n", mark.to_string().repeat(*run));
                let mut rows = render_with(
                    &format!("{opener}{src}"),
                    layout.width,
                    layout.palette,
                    None,
                    Some(*code),
                    CodeHeader::at(layout.rows),
                );
                for row in &mut rows {
                    row.src_end = row.src_end.and_then(|end| end.checked_sub(opener.len()));
                }
                rows
            }
            Committed::Part(Resume::Hang(hang)) => render(
                src,
                layout.width,
                layout.palette,
                Some(hang),
                CodeHeader::at(layout.rows),
            ),
            Committed::Nothing | Committed::Blocks | Committed::Part(Resume::Block) => render(
                src,
                layout.width,
                layout.palette,
                None,
                CodeHeader::at(layout.rows),
            ),
        }
    }

    /// Commits every block that ended, commits the head of the open block when it outgrows the budget, and refreshes
    /// the live tail.
    fn settle(&mut self, layout: Layout) -> Vec<Line> {
        let mut out = Vec::new();
        let (closed, _) = split_chunks(&self.open, self.committed.fence());
        if !closed.is_empty() {
            let consumed: usize = closed.iter().map(|chunk| chunk.len()).sum();
            let chunks: Vec<String> = closed.into_iter().map(str::to_owned).collect();
            for chunk in &chunks {
                let rows = self.render_open(chunk, layout);
                self.append(&mut out, rows.into_iter().map(|row| row.line));
                self.committed = mem::take(&mut self.committed).ended();
            }
            self.open.drain(..consumed);
        }
        let rows = loop {
            let rows = self.render_open(&self.open, layout);
            let lead = usize::from(self.committed.blank_before() && !rows.is_empty());
            let budget = usize::from(layout.budget).saturating_sub(lead).max(1);
            if rows.len() <= budget || !self.cut(&rows, budget, &mut out) {
                break rows;
            }
        };
        let tail = match hide_open_markers(&self.open) {
            Some(masked) if self.committed.fence().is_none() => Tail::Masked {
                shown: self.render_open(&masked, layout),
                rows,
            },
            Some(_) | None => Tail::Plain(rows),
        };
        self.tail = TailState::Settled { layout, tail };
        out
    }

    /// Where the source can be cut after row `count - 1` of `rows`, and how the rest continues.
    fn cut_at(&self, rows: &[Row], count: usize) -> Option<Cut> {
        let last = rows.get(count.checked_sub(1)?)?;
        let next = rows.get(count)?;
        let end = last.src_end?;
        if end >= self.open.len() {
            return None;
        }
        let remainder = self.open.get(end..)?;
        if last.leaf == next.leaf {
            if next.code.is_some()
                && let Some(code) = last.code
            {
                let (mark, run) = fence_at(self.open.get(..end)?, self.committed.fence())?;
                return Some(Cut {
                    at: end,
                    resume: Resume::Fence { mark, run, code },
                });
            }
            let rest = remainder.trim_start_matches([' ', '\n']);
            let shown: String = rows
                .iter()
                .take(count)
                .map(|row| row.line.plain())
                .collect::<Vec<_>>()
                .join("\n");
            let safe = !starts_block(rest) && !shows_open_markup(&shown);
            return safe.then(|| Cut {
                at: self.open.len() - rest.len(),
                resume: Resume::Hang(last.rest.clone()),
            });
        }
        next.fresh.then_some(Cut {
            at: end,
            resume: Resume::Block,
        })
    }

    /// Commits the first rows of the open block, leaving `budget` rows or fewer where the source allows. False when
    /// there is no safe place to cut.
    fn cut(&mut self, rows: &[Row], budget: usize, out: &mut Vec<Line>) -> bool {
        let want = rows.len() - budget;
        let Some((count, cut)) = (1..=want)
            .rev()
            .find_map(|count| self.cut_at(rows, count).map(|cut| (count, cut)))
        else {
            return false;
        };
        let head: Vec<Line> = rows
            .iter()
            .take(count)
            .map(|row| row.line.clone())
            .collect();
        self.append(out, head.into_iter());
        let remainder = self.open.get(cut.at..).unwrap_or("");
        self.open = match cut.resume {
            Resume::Fence { .. } => remainder.strip_prefix('\n').unwrap_or(remainder).to_owned(),
            Resume::Hang(_) => remainder.to_owned(),
            Resume::Block => remainder.trim_start_matches('\n').to_owned(),
        };
        self.committed = Committed::Part(cut.resume);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::{HlState, Lang};

    impl Stream {
        /// Adds text and settles immediately, for stream chunking tests.
        pub(crate) fn push(&mut self, text: &str, layout: Layout) -> Vec<Line> {
            self.push_delta(text);
            self.settle(layout)
        }
    }

    impl Stream {
        /// The live tail: rows of the open block, at the layout of the last `settle`.
        fn live(&self) -> &[Row] {
            self.tail.tail().rows()
        }
    }

    /// The reference rendering of a whole message: every block rendered on its own, a blank row between blocks.
    fn render_message(src: &str, layout: Layout) -> Vec<Line> {
        let (closed, open) = split_chunks(src, None);
        let mut out: Vec<Line> = Vec::new();
        for chunk in closed.into_iter().chain(std::iter::once(open)) {
            let rows = render(
                chunk,
                layout.width,
                layout.palette,
                None,
                CodeHeader::at(layout.rows),
            );
            if rows.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push(Line::new());
            }
            out.extend(rows.into_iter().map(|row| row.line));
        }
        out
    }
    use crate::style::{Depth, Style, Theme};
    use crate::testutil::Lcg;

    const CORPUS: &str = "Here is a plan for the change, written long enough that it wraps on a narrow terminal and keeps going for a while.\n\n- first item has quite a few words in it so that it wraps too\n- second item\n\n```rust\nfn main() {\n    let long_line = \"this code line is longer than a narrow terminal can show\";\n\n    println!(\"{}\", long_line);\n}\n```\n\n한글로 쓴 문장도 줄바꿈이 되어야 합니다. 두 글자씩 넓은 칸을 차지하는 글자가 섞여 있습니다.\n\nlast paragraph";

    fn layout(width: u16, budget: u16) -> Layout {
        Layout {
            width,
            rows: 24,
            budget,
            palette: Palette::new(Theme::Dark, Depth::TrueColor),
        }
    }

    fn texts(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    fn stream_in_chunks(
        text: &str,
        sizes: &[usize],
        layout: Layout,
        check_budget: bool,
    ) -> Vec<Line> {
        let mut stream = Stream::default();
        let mut out = Vec::new();
        let mut rest = text;
        let mut i = 0usize;
        while !rest.is_empty() {
            let mut size = sizes.get(i % sizes.len()).copied().unwrap_or(1).max(1);
            while !rest.is_char_boundary(size.min(rest.len())) {
                size += 1;
            }
            let (head, tail) = rest.split_at(size.min(rest.len()));
            out.extend(stream.push(head, layout));
            if check_budget {
                assert!(
                    stream.live().len() <= usize::from(layout.budget),
                    "the live tail stays within its budget: width {} budget {} open {:?}",
                    layout.width,
                    layout.budget,
                    stream.open
                );
            }
            rest = tail;
            i += 1;
        }
        out.extend(stream.finish(layout));
        out
    }

    #[test]
    fn any_chunking_gives_the_rows_of_one_shot_rendering() {
        for width in [20u16, 33, 80] {
            for budget in [2u16, 5, 40] {
                let reference = texts(&render_message(CORPUS, layout(width, 40)));
                for sizes in [&[1usize][..], &[3, 7, 2], &[11], &[64], &[1000]] {
                    let streamed = texts(&stream_in_chunks(
                        CORPUS,
                        sizes,
                        layout(width, budget),
                        false,
                    ));
                    assert_eq!(
                        streamed, reference,
                        "width {width} budget {budget} chunking {sizes:?}: streamed rows must equal one-shot rows"
                    );
                }
            }
        }
    }

    /// A fence closed with no blank line after it: the prose that follows belongs to the same chunk, and a cut right after
    /// the last code row would hand the closing fence to the next piece as a new opening one.
    const TIGHT: &str = "Before the code, a sentence that is long enough to wrap.\n```sh\ncargo build --release --workspace --all-targets\ncargo test\n```\nright after the fence, a paragraph that is long enough to wrap too\nand goes on.";

    const RICH: &str = "A **bold phrase that is long enough to wrap across several rows** and `inline code with spaces inside` plus a [link text that wraps](https://example.com/a/very/long/path) and *emphasis spanning words* ending.\n\n1. first numbered item with enough words to wrap around\n2. second item\n   - nested bullet with some more words to wrap\n   - another nested\n3. third\n\n> a quoted paragraph that is long enough to wrap on a narrow terminal\n> and continues\n\n# A heading that is long enough to wrap on narrow terminals\n\n~~~text\ntilde fence content that is long enough to need wrapping at narrow widths\n\nafter blank\n~~~\n\n---\n\nTail with an escaped \\* star and &amp; entity and - a dash and 1. a number inside the text, then a hard  \nbreak.";

    fn rows_so_far(stream: &Stream, committed: &[Line]) -> Vec<String> {
        let mut shown: Vec<String> = texts(committed);
        if stream.lead_blank() {
            shown.push(String::new());
        }
        shown.extend(stream.live().iter().map(|row| row.line.plain()));
        shown
    }

    #[test]
    fn at_every_step_what_is_committed_plus_the_tail_is_the_one_shot_rendering() {
        for text in [CORPUS, RICH, TIGHT] {
            for width in [17u16, 23, 40] {
                for budget in [2u16, 4, 30] {
                    for seed in 0..12u64 {
                        let mut rng = Lcg(seed + 1);
                        let mut stream = Stream::default();
                        let mut committed: Vec<Line> = Vec::new();
                        let mut so_far = String::new();
                        let mut rest = text;
                        while !rest.is_empty() {
                            let mut size =
                                1 + rng.below(1 + 2 * usize::try_from(seed).unwrap_or(0));
                            while !rest.is_char_boundary(size.min(rest.len())) {
                                size += 1;
                            }
                            let (head, tail) = rest.split_at(size.min(rest.len()));
                            let before = committed.len();
                            committed.extend(stream.push(head, layout(width, budget)));
                            assert!(committed.len() >= before, "committed rows only ever grow");
                            so_far.push_str(head);
                            rest = tail;
                            assert_eq!(
                                rows_so_far(&stream, &committed),
                                texts(&render_message(&so_far, layout(width, 40))),
                                "width {width} budget {budget} seed {seed} after {} bytes: committed rows plus the tail must be the one-shot rendering of the text so far",
                                so_far.len()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_plain_paragraph_and_a_code_block_stay_within_the_budget() {
        let text = format!(
            "{}\n\n```\n{}\n```\n",
            "word ".repeat(60),
            "let x = 1;\n".repeat(30)
        );
        for width in [20u16, 40] {
            for budget in [1u16, 3, 8] {
                let streamed = texts(&stream_in_chunks(
                    &text,
                    &[1, 5, 13],
                    layout(width, budget),
                    true,
                ));
                assert_eq!(
                    streamed,
                    texts(&render_message(&text, layout(width, 40))),
                    "width {width} budget {budget}: the rows are the one-shot rows"
                );
            }
        }
    }

    #[test]
    fn a_long_block_is_committed_while_it_streams() {
        let text = "word ".repeat(200);
        let mut stream = Stream::default();
        let mut committed = 0usize;
        for piece in text.as_bytes().chunks(10) {
            committed += stream
                .push(std::str::from_utf8(piece).unwrap_or(""), layout(30, 3))
                .len();
        }
        assert!(
            committed > 20,
            "most of a 200-word paragraph must already be in the scrollback before it ends: {committed}"
        );
        assert!(
            stream.live().len() <= 3,
            "and the live tail stays within its budget"
        );
    }

    #[test]
    fn resize_mid_stream_keeps_every_word() {
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau";
        let mut stream = Stream::default();
        let mut out = Vec::new();
        out.extend(stream.push(&text[..40], layout(30, 2)));
        out.extend(stream.relayout(layout(17, 2)));
        assert!(
            stream.live().len() <= 2 && stream.live().iter().all(|row| row.line.width() <= 17),
            "the open block is laid out again at once: {:?}",
            texts(
                &stream
                    .live()
                    .iter()
                    .map(|row| row.line.clone())
                    .collect::<Vec<_>>()
            )
        );
        out.extend(stream.push(&text[40..], layout(17, 2)));
        out.extend(stream.finish(layout(23, 2)));
        let words: Vec<String> = texts(&out)
            .join(" ")
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let want: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        assert_eq!(
            words, want,
            "a resize between deltas must neither drop nor repeat text"
        );
    }

    /// Streams `text` in small pieces at `layout` and returns the stream with what it committed.
    fn streamed(text: &str, layout: Layout) -> (Stream, Vec<Line>) {
        let mut stream = Stream::default();
        let mut out = Vec::new();
        for piece in text.as_bytes().chunks(7) {
            out.extend(stream.push(std::str::from_utf8(piece).unwrap_or(""), layout));
        }
        (stream, out)
    }

    #[test]
    fn the_open_block_is_cut_in_a_paragraph_a_code_block_or_between_blocks() {
        let narrow = layout(30, 3);
        let (paragraph, _) = streamed(&"word ".repeat(80), narrow);
        assert!(
            matches!(paragraph.committed, Committed::Part(Resume::Hang(_))),
            "a paragraph cut mid-way carries its hanging indent: {:?}",
            paragraph.committed
        );
        let (code, _) = streamed(&format!("```rust\n{}", "let x = 1;\n".repeat(30)), narrow);
        assert!(
            matches!(
                code.committed,
                Committed::Part(Resume::Fence {
                    mark: '`',
                    run: 3,
                    code: CodeResume {
                        lang: Lang::Rust,
                        ..
                    },
                })
            ),
            "a code block cut mid-way carries its fence: {:?}",
            code.committed
        );
        let (items, _) = streamed(&"- item\n".repeat(30), narrow);
        assert!(
            matches!(items.committed, Committed::Part(Resume::Block)),
            "a cut between two list items carries neither an indent nor a fence: {:?}",
            items.committed
        );
        for (name, stream) in [("paragraph", paragraph), ("code", code), ("items", items)] {
            assert!(
                !stream.lead_blank(),
                "the rest of a cut block follows its first rows with no blank row ({name})"
            );
        }
    }

    #[test]
    fn a_blank_row_separates_blocks_and_only_blocks() {
        let wide = layout(40, 30);
        let mut stream = Stream::default();
        assert!(
            !stream.lead_blank(),
            "nothing committed, nothing to separate from"
        );
        let first = stream.push("first\n\nsecond", wide);
        assert_eq!(texts(&first), ["first"], "the first block ended");
        assert!(
            matches!(stream.committed, Committed::Blocks),
            "a block ended and the next one is open: {:?}",
            stream.committed
        );
        assert!(
            stream.lead_blank(),
            "the open block has a blank row before it"
        );
        let rest = stream.finish(wide);
        assert_eq!(
            texts(&rest),
            ["", "second"],
            "and it is committed with that blank row first"
        );
        assert!(
            matches!(stream.committed, Committed::Nothing) && !stream.lead_blank(),
            "a finished stream is a new one"
        );
    }

    #[test]
    fn a_relayout_and_a_delta_commute_while_the_layout_stays_the_same() {
        for text in [CORPUS, RICH, TIGHT] {
            for (width, budget) in [(17u16, 2u16), (23, 4), (40, 30)] {
                for seed in 0..6u64 {
                    let at = layout(width, budget);
                    let mut rng = Lcg(seed + 1);
                    let mut plain = Stream::default();
                    let mut again = Stream::default();
                    let (mut plain_out, mut again_out) = (Vec::new(), Vec::new());
                    again_out.extend(again.relayout(at));
                    let mut rest = text;
                    while !rest.is_empty() {
                        let mut size = 1 + rng.below(12);
                        while !rest.is_char_boundary(size.min(rest.len())) {
                            size += 1;
                        }
                        let (head, tail) = rest.split_at(size.min(rest.len()));
                        rest = tail;
                        plain_out.extend(plain.push(head, at));
                        again_out.extend(again.push(head, at));
                        again_out.extend(again.relayout(at));
                        assert_eq!(
                            (texts(&plain_out), plain.lead_blank()),
                            (texts(&again_out), again.lead_blank()),
                            "width {width} budget {budget} seed {seed}: a relayout at the layout the delta was laid out at changes nothing, before or after it"
                        );
                    }
                    plain_out.extend(plain.finish(at));
                    again_out.extend(again.finish(at));
                    assert_eq!(
                        texts(&plain_out),
                        texts(&again_out),
                        "width {width} budget {budget} seed {seed}: and the finished message is the same"
                    );
                }
            }
        }
    }

    #[test]
    fn an_empty_stream_has_nothing_to_relayout_or_finish_and_a_finished_one_starts_over() {
        let at = layout(30, 3);
        let mut stream = Stream::default();
        assert!(
            stream.relayout(at).is_empty() && stream.finish(at).is_empty(),
            "a stream that was given nothing commits nothing, whichever of the two comes first"
        );
        assert!(
            matches!(stream.committed, Committed::Nothing) && stream.shown().is_empty(),
            "and stays at its start: {:?}",
            stream.committed
        );
        let first = stream.push("one\n\ntwo", at);
        assert_eq!(texts(&first), ["one"], "a block ended");
        stream.finish(at);
        let again = stream.push("three", at);
        assert!(
            again.is_empty() && !stream.lead_blank(),
            "a message that follows a finished one has no blank row before it: it starts over"
        );
        assert_eq!(
            texts(&stream.finish(at)),
            ["three"],
            "and is committed on its own"
        );
    }

    #[test]
    fn a_cut_paragraph_resumes_under_the_indent_its_rows_recorded() {
        let mut stream = Stream {
            committed: Committed::Part(Resume::Hang(Line::styled("  ", Style::DEFAULT))),
            ..Stream::default()
        };
        stream.push("the rest of it", layout(40, 4));
        assert_eq!(
            texts(
                &stream
                    .shown()
                    .iter()
                    .map(|row| row.line.clone())
                    .collect::<Vec<_>>()
            ),
            ["  the rest of it"],
            "the rows after a cut carry the indent the first rows' rendering recorded, not a fresh paragraph's"
        );
        assert!(
            !stream.lead_blank(),
            "and follow the committed rows with no blank row"
        );
    }

    #[test]
    fn each_phase_answers_the_questions_the_rows_ask() {
        let hang = || Committed::Part(Resume::Hang(Line::new()));
        let fence = || {
            Committed::Part(Resume::Fence {
                mark: '~',
                run: 4,
                code: CodeResume {
                    lang: Lang::Plain,
                    state: HlState::Normal,
                },
            })
        };
        let block = || Committed::Part(Resume::Block);
        let phases = [
            (Committed::Nothing, false, None),
            (Committed::Blocks, true, None),
            (hang(), false, None),
            (fence(), false, Some(('~', 4))),
            (block(), false, None),
        ];
        for (phase, blank, in_fence) in phases {
            assert_eq!(
                phase.blank_before(),
                blank,
                "only a block that ended wants a blank row before the next: {phase:?}"
            );
            assert_eq!(
                phase.fence(),
                in_fence,
                "only a cut code block has a fence to resume in: {phase:?}"
            );
        }
        assert!(
            matches!(Committed::Nothing.ended(), Committed::Nothing),
            "a block that ended with nothing committed leaves nothing committed"
        );
        for (name, phase) in [
            ("blocks", Committed::Blocks),
            ("paragraph", hang()),
            ("code", fence()),
            ("between blocks", block()),
        ] {
            assert!(
                matches!(phase.ended(), Committed::Blocks),
                "a block that ended, cut or not, is whole blocks in the scrollback ({name})"
            );
        }
    }

    #[test]
    fn only_markers_still_waiting_for_their_closer_are_hidden() {
        let cases = [
            ("a **b", Some("a b")),
            ("a **b** c", None),
            ("**bold *it", Some("bold it")),
            ("`code` and **x", Some("`code` and x")),
            ("3. **`\"\".parse::", Some("3. \"\".parse::")),
            ("snake_case_name", None),
            ("a \\*b", None),
            ("x * y", None),
            ("```rust\nlet a = **b;", None),
            ("use `a **b` here", None),
        ];
        for (src, want) in cases {
            assert_eq!(hide_open_markers(src).as_deref(), want, "{src:?}");
        }
    }

    #[test]
    fn an_open_marker_shows_plain_until_its_closer_comes() {
        let plain = |rows: &[Row]| rows.iter().map(|row| row.line.plain()).collect::<Vec<_>>();
        let mut stream = Stream::default();
        stream.push("3. **`\"\".parse::", layout(60, 6));
        assert_eq!(
            plain(stream.shown()),
            ["3. \"\".parse::"],
            "no raw `**` or backtick while the closers are on their way"
        );
        assert_ne!(
            plain(stream.live()),
            plain(stream.shown()),
            "the source itself is untouched"
        );
        stream.push("<i32>()` fails**", layout(60, 6));
        let lines = |rows: &[Row]| rows.iter().map(|row| row.line.clone()).collect::<Vec<_>>();
        assert_eq!(
            lines(stream.shown()),
            lines(stream.live()),
            "once closed, the tail is the one-shot rendering, styles and all"
        );
        assert_eq!(plain(stream.shown()), ["3. \"\".parse::<i32>() fails"]);
    }
}
