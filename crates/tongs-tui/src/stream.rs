//! A streaming message: text arrives in any chunking, rows become final as soon as they cannot change, and rows that
//! are final leave for the scrollback. What stays is the live tail.
//!
//! The rule that makes it safe: a block ends at a blank line outside a code fence, and rendering the blocks one by one
//! gives the same rows as rendering the whole message (`markdown::split_chunks`). When the block still open grows past
//! the live budget, its first rows are committed too, cut at a place in the source the rows record, and the rest of the
//! block carries on with the same hanging indent. Either way a committed row is never rewritten, and the committed
//! rows are the same whatever the chunking of the stream was.

use crate::markdown::{Row, fence_at, render, split_chunks};
use crate::style::Palette;
use crate::text::Line;

/// How much room a rendering has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    /// Columns.
    pub(crate) width: u16,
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
    /// The hanging indent of a paragraph whose first rows were committed.
    cont: Option<Line>,
    /// The fence the open block's source begins inside (its first rows were committed): the opening line is not in
    /// `open`, so rendering puts one back.
    fence: Option<(char, usize)>,
    /// Something of this message has been committed: the next block gets a blank row before it.
    committed_any: bool,
    /// The first rows of the open chunk were committed: its next rows follow with no blank row.
    mid_block: bool,
    rows: Vec<Row>,
    /// The open block drawn with its unclosed markers hidden; `None` when that is `rows` as they are.
    masked: Option<Vec<Row>>,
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
    let chars: Vec<char> = text.chars().collect();
    chars.iter().enumerate().any(|(i, c)| match c {
        '*' | '`' | '[' | ']' | '~' | '<' | '\\' | '&' => true,
        '_' => {
            let before = i
                .checked_sub(1)
                .and_then(|j| chars.get(j))
                .is_some_and(|b| b.is_alphanumeric());
            let after = chars.get(i + 1).is_some_and(|a| a.is_alphanumeric());
            !(before && after)
        }
        _ => false,
    })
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
    cut.sort_unstable();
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
        self.masked.as_deref().unwrap_or(&self.rows)
    }

    /// Whether a blank row separates the live tail from what was committed before it: the row the tail will have in
    /// the scrollback, shown while it is still live so that committing it moves nothing.
    pub(crate) fn lead_blank(&self) -> bool {
        self.committed_any && !self.mid_block && !self.rows.is_empty()
    }

    /// Adds text and returns the lines that became final.
    pub(crate) fn push(&mut self, text: &str, layout: Layout) -> Vec<Line> {
        self.open.push_str(text);
        self.settle(layout)
    }

    /// Re-lays out the open block (the terminal changed size or the budget did) and returns the lines that became
    /// final.
    pub(crate) fn relayout(&mut self, layout: Layout) -> Vec<Line> {
        self.settle(layout)
    }

    /// The message ended: every row is final. Returns them and empties the stream.
    pub(crate) fn finish(&mut self, layout: Layout) -> Vec<Line> {
        let mut out = self.settle(layout);
        let rows = std::mem::take(&mut self.rows);
        self.append(&mut out, rows.into_iter().map(|row| row.line));
        *self = Stream::default();
        out
    }

    fn append(&mut self, out: &mut Vec<Line>, rows: impl Iterator<Item = Line>) {
        let mut rows = rows.peekable();
        if rows.peek().is_none() {
            return;
        }
        if self.committed_any && !self.mid_block {
            out.push(Line::new());
        }
        out.extend(rows);
        self.committed_any = true;
        self.mid_block = false;
    }

    fn opener(&self) -> String {
        self.fence.map_or_else(String::new, |(mark, run)| {
            format!("{}\n", mark.to_string().repeat(run))
        })
    }

    fn render_open(&self, src: &str, layout: Layout) -> Vec<Row> {
        if self.fence.is_some() {
            let opener = self.opener();
            let mut rows = render(
                &format!("{opener}{src}"),
                layout.width,
                layout.palette,
                None,
            );
            for row in &mut rows {
                row.src_end = row.src_end.and_then(|end| end.checked_sub(opener.len()));
            }
            rows
        } else {
            render(src, layout.width, layout.palette, self.cont.as_ref())
        }
    }

    /// Commits every block that ended, commits the head of the open block when it outgrows the budget, and refreshes
    /// the live tail.
    fn settle(&mut self, layout: Layout) -> Vec<Line> {
        let mut out = Vec::new();
        let (closed, _) = split_chunks(&self.open, self.fence);
        let consumed: usize = closed.iter().map(|chunk| chunk.len()).sum();
        let chunks: Vec<String> = closed.into_iter().map(str::to_owned).collect();
        for chunk in &chunks {
            let rows = self.render_open(chunk, layout);
            self.append(&mut out, rows.into_iter().map(|row| row.line));
            self.cont = None;
            self.fence = None;
            self.mid_block = false;
        }
        self.open.drain(..consumed);
        loop {
            self.rows = self.render_open(&self.open, layout);
            let lead = usize::from(self.lead_blank());
            let budget = usize::from(layout.budget).saturating_sub(lead).max(1);
            if self.rows.len() <= budget || !self.cut(budget, &mut out) {
                break;
            }
        }
        self.masked = match hide_open_markers(&self.open) {
            Some(masked) if self.fence.is_none() => Some(self.render_open(&masked, layout)),
            Some(_) | None => None,
        };
        out
    }

    /// Whether the source can be cut after row `count - 1`, and how the rest continues: `(source offset, hanging
    /// indent, fence)`.
    #[expect(
        clippy::type_complexity,
        reason = "a private helper's one-off triple; a named struct would be used once"
    )]
    fn cut_at(&self, count: usize) -> Option<(usize, Option<Line>, Option<(char, usize)>)> {
        let last = self.rows.get(count.checked_sub(1)?)?;
        let next = self.rows.get(count)?;
        let end = last.src_end?;
        if end >= self.open.len() {
            return None;
        }
        let remainder = self.open.get(end..)?;
        if last.leaf == next.leaf {
            if next.code {
                let fence = fence_at(self.open.get(..end)?, self.fence)?;
                return Some((end, None, Some(fence)));
            }
            let rest = remainder.trim_start_matches([' ', '\n']);
            let shown: String = self
                .rows
                .iter()
                .take(count)
                .map(|row| row.line.plain())
                .collect::<Vec<_>>()
                .join("\n");
            let safe = !starts_block(rest) && !shows_open_markup(&shown);
            return safe.then(|| (self.open.len() - rest.len(), Some(last.rest.clone()), None));
        }
        next.fresh.then_some((end, None, None))
    }

    /// Commits the first rows of the open block, leaving `budget` rows or fewer where the source allows. False when
    /// there is no safe place to cut.
    fn cut(&mut self, budget: usize, out: &mut Vec<Line>) -> bool {
        let want = self.rows.len() - budget;
        let Some((count, (end, hang, fence))) = (1..=want)
            .rev()
            .find_map(|count| self.cut_at(count).map(|cut| (count, cut)))
        else {
            return false;
        };
        let head: Vec<Line> = self
            .rows
            .iter()
            .take(count)
            .map(|row| row.line.clone())
            .collect();
        self.append(out, head.into_iter());
        let remainder = self.open.get(end..).unwrap_or("");
        self.open = if fence.is_some() {
            remainder.strip_prefix('\n').unwrap_or(remainder).to_owned()
        } else {
            remainder.to_owned()
        };
        if hang.is_none() && fence.is_none() {
            self.open = self.open.trim_start_matches('\n').to_owned();
        }
        self.cont = hang;
        self.fence = fence;
        self.mid_block = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Stream {
        /// The live tail: rows of the open block, at the layout of the last `settle`.
        fn live(&self) -> &[Row] {
            &self.rows
        }
    }

    /// The reference rendering of a whole message: every block rendered on its own, a blank row between blocks.
    fn render_message(src: &str, layout: Layout) -> Vec<Line> {
        let (closed, open) = split_chunks(src, None);
        let mut out: Vec<Line> = Vec::new();
        for chunk in closed.into_iter().chain(std::iter::once(open)) {
            let rows = render(chunk, layout.width, layout.palette, None);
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
    use crate::style::{Depth, Theme};
    use crate::testutil::Lcg;

    const CORPUS: &str = "Here is a plan for the change, written long enough that it wraps on a narrow terminal and keeps going for a while.\n\n- first item has quite a few words in it so that it wraps too\n- second item\n\n```rust\nfn main() {\n    let long_line = \"this code line is longer than a narrow terminal can show\";\n\n    println!(\"{}\", long_line);\n}\n```\n\n한글로 쓴 문장도 줄바꿈이 되어야 합니다. 두 글자씩 넓은 칸을 차지하는 글자가 섞여 있습니다.\n\nlast paragraph";

    fn layout(width: u16, budget: u16) -> Layout {
        Layout {
            width,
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
        if stream.committed_any && !stream.mid_block && !stream.live().is_empty() {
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
