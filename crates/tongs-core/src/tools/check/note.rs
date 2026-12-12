//! The block a check appends to a `write` or `edit` result: one marker line, then at most [`SHOWN`] new findings, each a
//! line and its evidence, inside [`BYTES`]. The words are a function of the findings alone, so the same file gives the
//! same bytes on every machine.
//!
//! ```text
//! created app.js (812 bytes)
//! note: check app.js (node --check): 2 new, 1 still open
//! app.js:12: Unexpected token '}'
//!     if (x > 0 }
//! app.js:30: missing ) after argument list
//!     render(items, 3;
//! ```

use super::history::{HELD, Reported};
use super::record::By;
use crate::tools::support::push_fmt;

/// What a line of the block starts with when the program, not the tool, wrote it: the lines the model may match on.
pub(crate) const MARKER: &str = "note: check ";

// PIN(2026-12-12): design values of the block: five findings and about 600 bytes (some 150 tokens) are what a model
// reads once and acts on; a longer list is a file that should be written again, not patched. Derived from the budget the
// result is held to ([d]), not measured.
/// The most findings a note shows.
pub(crate) const SHOWN: usize = 5;
/// The size the note aims to stay inside, in bytes. The first finding is always shown, so a very long path can pass it.
pub(crate) const BYTES: usize = 600;

/// The line that says how many findings are left unshown.
fn more_line(count: usize) -> String {
    format!("+{count} more new")
}

/// The block for a check of `path` by `by`, or `None` when there is nothing to say. Each line ends with a line feed
/// except the last; the caller puts one before the block.
pub(crate) fn render(path: &str, by: &By, reported: &Reported) -> Option<String> {
    match reported {
        Reported::Quiet => None,
        Reported::Clean { was: Some(was) } => Some(format!(
            "{MARKER}{path} ({}): no findings now; {was} were open",
            by.words()
        )),
        // A clean scan says nothing: it cannot tell a program that works from one it does not read. A parser or the JSON
        // reader ran, and its pass is a fact the model need not check again.
        Reported::Clean { was: None } => by
            .parsed()
            .then(|| format!("{MARKER}{path} ({}): passed", by.words())),
        Reported::Open { new, open, held } => {
            let mut parts = Vec::new();
            if new.is_empty() {
                parts.push(format!("no new, {open} still open"));
            } else {
                parts.push(format!("{} new", new.len()));
                if *open > new.len() {
                    parts.push(format!("{} still open", open - new.len()));
                }
            }
            let mut out = format!("{MARKER}{path} ({}): {}", by.words(), parts.join(", "));
            if *held >= HELD {
                push_fmt(
                    &mut out,
                    format_args!(
                        "\nsame findings remain since {} edits",
                        held.saturating_sub(1)
                    ),
                );
            }
            let mut shown = 0;
            for finding in new.iter().take(SHOWN) {
                let place = finding
                    .line()
                    .map_or_else(|| path.to_owned(), |line| format!("{path}:{line}"));
                let mut block = format!("\n{place}: {}", finding.message());
                if !finding.evidence().is_empty() {
                    push_fmt(&mut block, format_args!("\n    {}", finding.evidence()));
                }
                let more = more_line(new.len() - shown - 1).len() + 1;
                if shown > 0 && out.len() + block.len() + more > BYTES {
                    break;
                }
                out.push_str(&block);
                shown += 1;
            }
            if shown < new.len() {
                out.push('\n');
                out.push_str(&more_line(new.len() - shown));
            }
            Some(out)
        }
    }
}
