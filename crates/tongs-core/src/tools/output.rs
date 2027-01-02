use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use memchr::{memchr_iter, memrchr};
use similar::{Algorithm, ChangeTag, TextDiff};

use super::check::CheckRecord;
use crate::image::LabeledImage;
use crate::outbox::Post;
use crate::sight::Sees;
use crate::todo::TodoList;

// PIN(2026-12-13): design value, the same bound as a call event's preview (`events::PREVIEW`, 512): a surface shows one
// row of it, and the event ring holds thousands of events.
const SAID_MAX: usize = 512;

// PIN(2027-01-02): design value: a test runner's last lines name the test that failed and the count, and five rows are a
// quarter of a 24-row screen. 300 bytes are 100 Hangul syllables, two rows of an 80-column screen, where a row shows one.
const SAID_LINES: usize = 5;
const SAID_LINE_MAX: usize = 300;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Said {
    #[default]
    Nothing,
    Line(Arc<str>),
    Sandbox([&'static str; 2]),
    Job(Arc<str>),
}

impl Said {
    #[must_use]
    pub fn line(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() {
            return Self::Nothing;
        }
        let end = text.floor_char_boundary(SAID_MAX);
        Self::Line(Arc::from(text.get(..end).unwrap_or_default()))
    }

    #[must_use]
    pub fn last_lines<'a>(lines: impl DoubleEndedIterator<Item = &'a str>) -> Self {
        let mut last: Vec<&str> = lines
            .rev()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .take(SAID_LINES)
            .collect();
        last.reverse();
        let indent = |line: &str| line.len() - line.trim_start().len();
        let shared = last.iter().copied().map(indent).min().unwrap_or(0);
        let mut text = String::new();
        for line in last {
            if !text.is_empty() {
                text.push('\n');
            }
            let line = line.get(shared..).unwrap_or_else(|| line.trim_start());
            let end = line.floor_char_boundary(SAID_LINE_MAX);
            text.push_str(line.get(..end).unwrap_or_default());
            if end < line.len() {
                text.push('…');
            }
        }
        if text.is_empty() {
            Self::Nothing
        } else {
            Self::Line(Arc::from(text))
        }
    }

    #[must_use]
    pub fn job(row: &str) -> Self {
        match Self::line(row) {
            Self::Line(row) => Self::Job(row),
            Self::Nothing | Self::Sandbox(_) | Self::Job(_) => Self::Nothing,
        }
    }
}

// PIN(2026-12-13): design value from the tongs242 contract (item 3): 8 diff rows per call in the transcript, with
// overflow counted in `more_lines` and rendered as a single dim summary row.
pub const APPLIED_DIFF_ROWS: usize = 8;

// PIN(2026-12-13): design value; wide enough for any readable code row while bounding each event's memory.
const APPLIED_DIFF_LINE_BYTES: usize = 2048;

const APPLIED_DIFF_CONTEXT: usize = 1;

const APPLIED_DIFF_TIME: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedChange {
    pub added: usize,
    pub removed: usize,
    pub diff: String,
    pub more_lines: usize,
}

fn common_prefix_bytes(a: &[u8], b: &[u8]) -> usize {
    const CHUNK: usize = 64;
    let mut i = 0;
    let limit = a.len().min(b.len());
    while i + CHUNK <= limit && a.get(i..i + CHUNK) == b.get(i..i + CHUNK) {
        i += CHUNK;
    }
    while i < limit && a.get(i) == b.get(i) {
        i += 1;
    }
    i
}

fn common_suffix_bytes(a: &[u8], b: &[u8]) -> usize {
    const CHUNK: usize = 64;
    let mut n = 0;
    let limit = a.len().min(b.len());
    while n + CHUNK <= limit
        && a.get(a.len() - n - CHUNK..a.len() - n) == b.get(b.len() - n - CHUNK..b.len() - n)
    {
        n += CHUNK;
    }
    while n < limit && a.get(a.len() - 1 - n) == b.get(b.len() - 1 - n) {
        n += 1;
    }
    n
}

fn trim_unchanged_lines<'a>(before: &'a str, after: &'a str) -> (&'a str, &'a str, usize) {
    let ba = before.as_bytes();
    let bb = after.as_bytes();
    let prefix_end = common_prefix_bytes(ba, bb);
    let prefix_line_start =
        memrchr(b'\n', ba.get(..prefix_end).unwrap_or(&[])).map_or(0, |nl| nl + 1);
    let mut start = prefix_line_start;
    let mut kept_before = 0usize;
    while kept_before < APPLIED_DIFF_CONTEXT && start > 0 {
        start = memrchr(b'\n', ba.get(..start - 1).unwrap_or(&[])).map_or(0, |nl| nl + 1);
        kept_before += 1;
    }
    let skip_lines = memchr_iter(b'\n', ba.get(..start).unwrap_or(&[])).count();

    let rem_a = ba.get(prefix_line_start..).unwrap_or(&[]);
    let rem_b = bb.get(prefix_line_start..).unwrap_or(&[]);
    let suf = common_suffix_bytes(rem_a, rem_b);
    let (end_before, end_after) = if suf > 0 {
        let tail = ba.get(ba.len() - suf..).unwrap_or(&[]);
        let want_nls = 1 + APPLIED_DIFF_CONTEXT;
        let mut pos = 0usize;
        let mut nls = 0usize;
        for nl in memchr_iter(b'\n', tail) {
            pos = nl + 1;
            nls += 1;
            if nls >= want_nls {
                break;
            }
        }
        if nls >= want_nls && pos < tail.len() {
            let drop_tail = tail.len() - pos;
            (before.len() - drop_tail, after.len() - drop_tail)
        } else {
            (before.len(), after.len())
        }
    } else {
        (before.len(), after.len())
    };
    let trimmed_before = before.get(start..end_before).unwrap_or(before);
    let trimmed_after = after.get(start..end_after).unwrap_or(after);
    (trimmed_before, trimmed_after, skip_lines)
}

fn shift_hunk_header(line: &str, skip_lines: usize) -> Option<String> {
    let inner = line.strip_prefix("@@ -")?.strip_suffix(" @@")?;
    let (old_part, new_part) = inner.split_once(" +")?;
    let shift = |part: &str| -> Option<String> {
        if let Some((start, count)) = part.split_once(',') {
            let s: usize = start.parse().ok()?;
            Some(format!("{},{count}", s + skip_lines))
        } else {
            let s: usize = part.parse().ok()?;
            Some(format!("{}", s + skip_lines))
        }
    };
    Some(format!("@@ -{} +{} @@", shift(old_part)?, shift(new_part)?))
}

impl AppliedChange {
    #[must_use]
    pub fn of(before: &str, after: &str) -> Option<Self> {
        if before == after {
            return None;
        }
        let (trimmed_before, trimmed_after, skip_lines) = trim_unchanged_lines(before, after);
        let diff = TextDiff::configure()
            .algorithm(Algorithm::Myers)
            .timeout(APPLIED_DIFF_TIME)
            .diff_lines(trimmed_before, trimmed_after);
        let (mut added, mut removed) = (0usize, 0usize);
        for change in diff.iter_all_changes() {
            match change.tag() {
                ChangeTag::Insert => added += 1,
                ChangeTag::Delete => removed += 1,
                ChangeTag::Equal => {}
            }
        }
        let unified = diff
            .unified_diff()
            .context_radius(APPLIED_DIFF_CONTEXT)
            .to_string();
        let mut kept: Vec<String> = Vec::with_capacity(APPLIED_DIFF_ROWS);
        let mut total = 0usize;
        for line in unified.lines() {
            total += 1;
            if kept.len() <= APPLIED_DIFF_ROWS {
                let owned;
                let row = if skip_lines > 0
                    && line.starts_with("@@ -")
                    && let Some(shifted) = shift_hunk_header(line, skip_lines)
                {
                    owned = shifted;
                    owned.as_str()
                } else {
                    line
                };
                let end = row.floor_char_boundary(APPLIED_DIFF_LINE_BYTES);
                kept.push(row.get(..end).unwrap_or("").to_owned());
            }
        }
        // WHY: a row that says one line is left out takes the room of that line.
        if total > APPLIED_DIFF_ROWS + 1 {
            kept.truncate(APPLIED_DIFF_ROWS);
        }
        Some(Self {
            added,
            removed,
            more_lines: total - kept.len(),
            diff: kept.join("\n"),
        })
    }

    #[must_use]
    pub fn size(&self) -> String {
        match (self.added, self.removed) {
            (0, 0) => String::new(),
            (added, 0) => format!("+{added}"),
            (0, removed) => format!("−{removed}"),
            (added, removed) => format!("+{added} −{removed}"),
        }
    }

    #[must_use]
    pub fn wire_string(&self) -> String {
        if self.more_lines == 0 {
            self.diff.clone()
        } else {
            format!(
                "~ +{} -{} +{}\n{}",
                self.added, self.removed, self.more_lines, self.diff
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    text: String,
    exit: Option<i32>,
    images: Vec<LabeledImage>,
    post: Option<Post>,
    check: Option<Box<CheckRecord>>,
    said: Said,
    todo: Option<Arc<TodoList>>,
    change: Option<Box<AppliedChange>>,
    grant_dir: Option<PathBuf>,
}

impl ToolOutput {
    #[must_use]
    pub fn new(text: String) -> Self {
        Self {
            text,
            exit: None,
            images: Vec::new(),
            post: None,
            check: None,
            said: Said::Nothing,
            todo: None,
            change: None,
            grant_dir: None,
        }
    }

    #[must_use]
    pub fn with_change(mut self, change: AppliedChange) -> Self {
        self.change = Some(Box::new(change));
        self
    }

    #[must_use]
    pub fn change(&self) -> Option<&AppliedChange> {
        self.change.as_deref()
    }

    #[must_use]
    pub fn take_change(&mut self) -> Option<Box<AppliedChange>> {
        self.change.take()
    }

    #[must_use]
    pub fn with_todo(mut self, list: Arc<TodoList>) -> Self {
        self.todo = Some(list);
        self
    }

    #[must_use]
    pub fn todo(&self) -> Option<&Arc<TodoList>> {
        self.todo.as_ref()
    }

    #[must_use]
    pub fn with_text(mut self, text: String) -> Self {
        self.text = text;
        self
    }

    #[must_use]
    pub fn with_grant_dir(mut self, dir: PathBuf) -> Self {
        self.grant_dir = Some(dir);
        self
    }

    #[must_use]
    pub fn grant_dir(&self) -> Option<&Path> {
        self.grant_dir.as_deref()
    }

    #[must_use]
    pub fn with_said(mut self, said: Said) -> Self {
        self.said = said;
        self
    }

    #[must_use]
    pub const fn said(&self) -> &Said {
        &self.said
    }

    #[must_use]
    pub fn with_post(mut self, post: Post) -> Self {
        self.post = Some(post);
        self
    }

    #[must_use]
    pub fn with_check(mut self, check: CheckRecord) -> Self {
        self.check = Some(Box::new(check));
        self
    }

    #[must_use]
    pub fn check(&self) -> Option<&CheckRecord> {
        self.check.as_deref()
    }

    #[must_use]
    pub const fn post(&self) -> Option<&Post> {
        self.post.as_ref()
    }

    #[must_use]
    pub fn with_exit(mut self, exit: i32) -> Self {
        self.exit = Some(exit);
        self
    }

    #[must_use]
    pub fn with_images(mut self, _sees: Sees, images: Vec<LabeledImage>) -> Self {
        self.images = images;
        self
    }

    #[must_use]
    pub fn images(&self) -> &[LabeledImage] {
        &self.images
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn exit(&self) -> Option<i32> {
        self.exit
    }

    #[must_use]
    pub fn into_text(self) -> String {
        self.text
    }

    #[must_use]
    pub fn into_parts(self) -> (String, Vec<LabeledImage>) {
        (self.text, self.images)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_said_is_trimmed_and_a_blank_one_says_nothing() {
        assert_eq!(
            Said::line("  cp: cannot stat 'a'\t"),
            Said::Line(Arc::from("cp: cannot stat 'a'")),
            "the line is trimmed"
        );
        assert_eq!(Said::line(""), Said::Nothing, "no text, nothing said");
        assert_eq!(Said::line(" \t "), Said::Nothing, "blank is nothing");
    }

    #[test]
    fn the_last_lines_keep_their_order_and_their_indent_to_each_other_and_are_bounded() {
        let said = |text: &str| Said::last_lines(text.lines());
        assert_eq!(
            said("one\ntwo\n\nthree\nfour\n  \nfive\nsix\n"),
            Said::Line(Arc::from("two\nthree\nfour\nfive\nsix")),
            "the last five that are not blank"
        );
        assert_eq!(
            said("    error: no such item\n      --> src/lib.rs:3\n"),
            Said::Line(Arc::from("error: no such item\n  --> src/lib.rs:3")),
            "only the indent they share goes"
        );
        assert_eq!(said(" \n\n"), Said::Nothing);
        let Said::Line(long) = said(&format!("{}é tail\nend", "a".repeat(SAID_LINE_MAX - 1)))
        else {
            panic!("two lines are said");
        };
        assert_eq!(
            &*long,
            format!("{}…\nend", "a".repeat(SAID_LINE_MAX - 1)),
            "a long line is cut at a character and says so, and takes no room from the next"
        );
    }

    #[test]
    fn a_line_said_is_cut_at_a_characters_start_to_the_bound() {
        let long = "x".repeat(SAID_MAX + 40);
        let Said::Line(line) = Said::line(&long) else {
            panic!("a long line is said");
        };
        assert_eq!(line.len(), SAID_MAX, "cut to the bound");
        let wide = format!("{}é", "a".repeat(SAID_MAX - 1));
        let Said::Line(line) = Said::line(&wide) else {
            panic!("a wide line is said");
        };
        assert_eq!(
            line.len(),
            SAID_MAX - 1,
            "the character that crosses the bound goes whole"
        );
    }

    #[test]
    fn an_output_says_nothing_until_a_tool_gives_it_something_to_say() {
        let output = ToolOutput::new("ok".to_owned());
        assert_eq!(output.said(), &Said::Nothing, "the default is nothing");
        let output = output.with_said(Said::line("no"));
        assert_eq!(output.said(), &Said::Line(Arc::from("no")));
        assert_eq!(output.text(), "ok", "the model's text is not touched");
    }

    fn full_diff(before: &str, after: &str) -> Option<AppliedChange> {
        if before == after {
            return None;
        }
        let diff = TextDiff::configure()
            .algorithm(Algorithm::Myers)
            .diff_lines(before, after);
        let (mut added, mut removed) = (0usize, 0usize);
        for change in diff.iter_all_changes() {
            match change.tag() {
                ChangeTag::Insert => added += 1,
                ChangeTag::Delete => removed += 1,
                ChangeTag::Equal => {}
            }
        }
        let unified = diff
            .unified_diff()
            .context_radius(APPLIED_DIFF_CONTEXT)
            .to_string();
        let mut kept = Vec::with_capacity(APPLIED_DIFF_ROWS);
        let mut total = 0usize;
        for line in unified.lines() {
            total += 1;
            if kept.len() <= APPLIED_DIFF_ROWS {
                let end = line.floor_char_boundary(APPLIED_DIFF_LINE_BYTES);
                kept.push(line.get(..end).unwrap_or(""));
            }
        }
        if total > APPLIED_DIFF_ROWS + 1 {
            kept.truncate(APPLIED_DIFF_ROWS);
        }
        Some(AppliedChange {
            added,
            removed,
            more_lines: total - kept.len(),
            diff: kept.join("\n"),
        })
    }

    #[test]
    fn a_change_one_line_over_its_bound_is_kept_whole() {
        for (lines, kept, more) in [(7, 8, 0), (8, 9, 0), (9, 8, 2), (20, 8, 13)] {
            let change = AppliedChange::of("", &"x\n".repeat(lines)).expect("a change");
            assert_eq!(
                (change.diff.lines().count(), change.more_lines),
                (kept, more),
                "{lines} new lines under one `@@` line"
            );
        }
    }

    #[test]
    fn applied_change_trimmed_matches_full_diff_across_edge_cases() {
        use std::fmt::Write as _;
        let mut big_before = String::new();
        for i in 0..500 {
            writeln!(big_before, "line {i} filler text").unwrap();
        }
        let big_after = big_before.replace("line 250 filler text", "line 250 edited");
        let cases: &[(&str, &str)] = &[
            ("a\n", "a\n"),
            ("", "first\n"),
            ("first\n", ""),
            ("a\nb\nc\n", "a\nB\nc\n"),
            ("a\nb\nc\nd\ne\n", "a\nb\nC\nd\ne\n"),
            ("a\nb\nc\nd\ne", "a\nb\nC\nd\ne"),
            ("a\nb\nc\nd\ne", "a\nb\nc\nd\nE"),
            ("a\nb\nc\nd\n", "a\nb\nc\nd"),
            ("a\nb\nb\nc\nd\n", "a\nb\nc\nd\n"),
            ("a\nb\nc\nd\n", "a\nb\nx\ny\nz\nc\nd\n"),
            (
                "0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n",
                "0\n1\n2\nA\nB\nC\nD\nE\nF\nG\nH\nI\n9\n10\n",
            ),
            (&big_before, &big_after),
        ];
        for (i, (before, after)) in cases.iter().enumerate() {
            assert_eq!(
                AppliedChange::of(before, after),
                full_diff(before, after),
                "case {i} diverged from full diff"
            );
        }
    }
}
