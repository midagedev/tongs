//! `ToolOutput`: what a tool that ran hands back.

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

/// The longest line a [`Said::Line`] keeps, in bytes.
// PIN(2026-12-13): design value, the same bound as a call event's preview (`events::PREVIEW`, 512): a surface shows one
// row of it, and the event ring holds thousands of events.
const SAID_MAX: usize = 512;

/// What a call that failed has to say for itself: one line a surface shows beside the call's row, so a person can tell a
/// refusal from a slip without waiting for the model to speak (design §11.4). It is for the person only: the model reads
/// the whole text in the `tool` entry, which this never changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Said {
    /// Nothing to add: the call did not fail, or has no line worth a row.
    #[default]
    Nothing,
    /// The last line a command wrote, trimmed and cut to a bound: stdout and stderr come through one pipe in arrival
    /// order, so this is the last of the two together, and an error comes last in nearly every command.
    Line(Arc<str>),
    /// The sandbox may have refused the command: the forms of its hint a person's screen has, the longer first
    /// ([`super::Sandbox::hint_forms`]).
    Sandbox([&'static str; 2]),
}

impl Said {
    /// The line `text` is, trimmed and cut at a character's start to the bound; [`Said::Nothing`] for text that is blank.
    #[must_use]
    pub fn line(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() {
            return Self::Nothing;
        }
        let end = text.floor_char_boundary(SAID_MAX);
        Self::Line(Arc::from(text.get(..end).unwrap_or_default()))
    }
}

/// Maximum unified diff rows kept per applied write or edit call (`@@` headers included).
// PIN(2026-12-13): design value from the tongs242 contract (item 3): 8 diff rows per call in the transcript, with
// overflow counted in `more_lines` and rendered as a single dim summary row.
pub const APPLIED_DIFF_ROWS: usize = 8;

/// Maximum bytes kept for a single unified diff row in [`AppliedChange`], so a minified file line never bloats the
/// event ring.
// PIN(2026-12-13): design value; wide enough for any readable code row while bounding each event's memory.
const APPLIED_DIFF_LINE_BYTES: usize = 2048;

/// Context lines kept above and below each hunk in [`AppliedChange`].
const APPLIED_DIFF_CONTEXT: usize = 1;

/// Time limit for the Myers diff search in [`AppliedChange::of`]; past it the diff stays exact.
const APPLIED_DIFF_TIME: Duration = Duration::from_millis(50);

/// Bounded unified diff of a file change as `write` or `edit` applied it, carried on
/// [`crate::events::Event::CallFinished`] for a surface to draw under the call's row. Never enters the model's
/// context or the journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedChange {
    /// Lines added across the whole applied change.
    pub added: usize,
    /// Lines removed across the whole applied change.
    pub removed: usize,
    /// Unified diff hunks with one context line above and below, bounded at [`APPLIED_DIFF_ROWS`] rows.
    pub diff: String,
    /// Number of unified diff rows beyond [`APPLIED_DIFF_ROWS`] that were omitted.
    pub more_lines: usize,
}

/// Byte offset of the first differing byte between `a` and `b`.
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

/// Number of identical trailing bytes between `a` and `b`.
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

/// Narrow `before` and `after` to the differing line range plus [`APPLIED_DIFF_CONTEXT`] context lines on each side,
/// returning `(trimmed_before, trimmed_after, skipped_leading_lines)`.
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
        // Keep the line containing the last differing byte plus `APPLIED_DIFF_CONTEXT` trailing lines.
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

/// Shifts a unified diff hunk header `@@ -a[,b] +c[,d] @@` forward by `skip_lines`.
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
    /// Computes the bounded applied change between `before` and `after`, or `None` when they are identical.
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
            if kept.len() < APPLIED_DIFF_ROWS {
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
        Some(Self {
            added,
            removed,
            diff: kept.join("\n"),
            more_lines: total.saturating_sub(APPLIED_DIFF_ROWS),
        })
    }

    /// The added/removed counts as a row writes them: `+2`, `−3`, `+4 −1`, or empty when both are zero.
    #[must_use]
    pub fn size(&self) -> String {
        match (self.added, self.removed) {
            (0, 0) => String::new(),
            (added, 0) => format!("+{added}"),
            (0, removed) => format!("−{removed}"),
            (added, removed) => format!("+{added} −{removed}"),
        }
    }

    /// Encodes this change as a single string for a UI event: plain unified diff when all rows fit, or prefixed by a
    /// `~ +<added> -<removed> +<more>` header line when rows beyond [`APPLIED_DIFF_ROWS`] were cut.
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

/// What the model reads after a tool ran: one text, deterministic for the same input (it enters the prefix, design
/// §7.5), the exit status of a tool that has one, and the images it returned, each with the label the model reads
/// before it. A command that exited non-zero and a search that found nothing are outputs, not errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    text: String,
    exit: Option<i32>,
    images: Vec<LabeledImage>,
    post: Option<Post>,
    /// Boxed: a tool's error holds the output it had produced when it stopped, and a record is as long as the whole of the
    /// rest, so an unboxed one makes every `Result` of every tool larger.
    check: Option<Box<CheckRecord>>,
    /// What a person is told beside the call's row when it failed.
    said: Said,
    /// The list a `todo` call set: the run compares it with the list before the call, says `unchanged:` when they are
    /// the same, and tells the surfaces ([`crate::events::Event::Todo`]).
    todo: Option<Arc<TodoList>>,
    /// Applied diff of a file write or edit for the surface's transcript; never enters the model's context.
    change: Option<Box<AppliedChange>>,
    /// A directory to grant read-only to the session's file tools after this call succeeds (used by
    /// the `skill` tool so companion files become readable for the rest of the session).
    grant_dir: Option<PathBuf>,
}

impl ToolOutput {
    /// An output holding `text`, with no exit status.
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

    /// This output with `change` as the bounded diff applied by a write or edit; the model's text is unchanged.
    #[must_use]
    pub fn with_change(mut self, change: AppliedChange) -> Self {
        self.change = Some(Box::new(change));
        self
    }

    /// The bounded diff applied by a write or edit, when present.
    #[must_use]
    pub fn change(&self) -> Option<&AppliedChange> {
        self.change.as_deref()
    }

    /// Takes the applied diff out of this output.
    #[must_use]
    pub fn take_change(&mut self) -> Option<Box<AppliedChange>> {
        self.change.take()
    }

    /// This output with `list` as the list the call set (the `todo` tool).
    #[must_use]
    pub fn with_todo(mut self, list: Arc<TodoList>) -> Self {
        self.todo = Some(list);
        self
    }

    /// The list the call set, for a `todo` call.
    #[must_use]
    pub fn todo(&self) -> Option<&Arc<TodoList>> {
        self.todo.as_ref()
    }

    /// This output with `text` in place of the text the model reads.
    #[must_use]
    pub fn with_text(mut self, text: String) -> Self {
        self.text = text;
        self
    }

    /// Requests that the session grant read-only access to `dir` for the file tools after this
    /// call succeeds, recorded like `--add-dir PATH:ro`.
    #[must_use]
    pub fn with_grant_dir(mut self, dir: PathBuf) -> Self {
        self.grant_dir = Some(dir);
        self
    }

    /// The directory this call asks to grant read-only to the session's file tools, if any.
    #[must_use]
    pub fn grant_dir(&self) -> Option<&Path> {
        self.grant_dir.as_deref()
    }

    /// This output with `said` as what a person is told beside the call's row; the text the model reads is unchanged.
    #[must_use]
    pub fn with_said(mut self, said: Said) -> Self {
        self.said = said;
        self
    }

    /// What a person is told beside the call's row when it failed.
    #[must_use]
    pub const fn said(&self) -> &Said {
        &self.said
    }

    /// This output with `post` as the line the call wrote to the outbox: the run says so as an event
    /// ([`crate::events::Event::Posted`]).
    #[must_use]
    pub fn with_post(mut self, post: Post) -> Self {
        self.post = Some(post);
        self
    }

    /// This output with `check` as the record of the check of the file the call wrote: the `tool` entry keeps it beside
    /// the result.
    #[must_use]
    pub fn with_check(mut self, check: CheckRecord) -> Self {
        self.check = Some(Box::new(check));
        self
    }

    /// The check of the file the call wrote, when one ran.
    #[must_use]
    pub fn check(&self) -> Option<&CheckRecord> {
        self.check.as_deref()
    }

    /// The line the call wrote to the outbox, when it wrote one.
    #[must_use]
    pub const fn post(&self) -> Option<&Post> {
        self.post.as_ref()
    }

    /// This output with `exit` as its exit status: the code a command exited with, or 128 + the signal that ended it.
    /// The `tool` entry records it beside the text (design §3.1).
    #[must_use]
    pub fn with_exit(mut self, exit: i32) -> Self {
        self.exit = Some(exit);
        self
    }

    /// This output with `images` after its text, in order. The `tool` entry records each with its label and the
    /// session keeps the bytes in a blob file; the model reads them in the user message that follows the turn's last
    /// tool message (the vision design §b), never in the tool message. `sees` is the proof that the engine takes
    /// images ([`crate::sight::Sight::sees`]): a tool that has none cannot call this, so no image is made for an engine
    /// that does not take one.
    #[must_use]
    pub fn with_images(mut self, _sees: Sees, images: Vec<LabeledImage>) -> Self {
        self.images = images;
        self
    }

    /// The images the tool returned, in order.
    #[must_use]
    pub fn images(&self) -> &[LabeledImage] {
        &self.images
    }

    /// The text the model reads.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The exit status, for a tool that has one; `None` for a command that was ended (a timeout) and for every tool
    /// without a process.
    #[must_use]
    pub fn exit(&self) -> Option<i32> {
        self.exit
    }

    /// The text, consuming the output.
    #[must_use]
    pub fn into_text(self) -> String {
        self.text
    }

    /// The text and the images, consuming the output.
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
    fn a_line_said_is_cut_at_a_characters_start_to_the_bound() {
        let long = "x".repeat(SAID_MAX + 40);
        let Said::Line(line) = Said::line(&long) else {
            panic!("a long line is said");
        };
        assert_eq!(line.len(), SAID_MAX, "cut to the bound");
        // A two-byte character across the bound is left out whole, never split.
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
            if kept.len() < APPLIED_DIFF_ROWS {
                let end = line.floor_char_boundary(APPLIED_DIFF_LINE_BYTES);
                kept.push(line.get(..end).unwrap_or(""));
            }
        }
        Some(AppliedChange {
            added,
            removed,
            diff: kept.join("\n"),
            more_lines: total.saturating_sub(APPLIED_DIFF_ROWS),
        })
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
