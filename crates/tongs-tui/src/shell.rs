//! The transcript's rows for a command the person ran with `!`: the line, what it wrote, and how it ended.
//!
//! ```text
//! ! cargo test --workspace
//!   running 12 tests
//!   … 31 rows not shown · the model reads 2481 bytes
//!   test result: FAILED. 11 passed; 1 failed
//! ✗ exit 101  3s
//! ```
//!
//! Everything a command wrote is neutralised (every span is made by `Span::new`, which replaces control characters) and
//! bounded twice: the core bounds its bytes (the output the
//! model reads is the output shown), and these rows bound what a screen holds, [`MAX_ROWS`], with the cut said in a
//! row of its own, which also says how many bytes of the output the model reads (all of what the core kept, not the
//! rows that fit). A row longer than the width is cut with an ellipsis, never wrapped, so a command that wrote one very
//! long line costs one row.

use crate::cards::Took;
use crate::event::ShellEnd;
use crate::style::{Palette, Role};
use crate::text::Line;
use crate::width::{clean, display_width, wrap_words};

// PIN(2026-12-11): design values. A command's output is for a glance, and the whole of it is in the journal and in what
// the model reads: sixteen rows are two thirds of a 24-row screen, which leaves the composer and the status in view
// after them. The head is longer than the tail (8 and 7) because the first lines say what ran and the last say how it
// ended, and one row says how many were left out.
const MAX_ROWS: usize = 16;
const HEAD_ROWS: usize = 8;

/// The rows of a command that ended: its line, its output, its ending, in that order, at `width` cells. `took` is the
/// time on the ending's row, for a command that ran in front of the person; a command restored from a journal has none.
pub(crate) fn shell_rows(
    command: &str,
    end: ShellEnd,
    output: &str,
    took: Took,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let mut rows = echo_rows(command, width, palette);
    rows.extend(output_rows(output, width, palette));
    rows.push(end_row(end, took, width, palette));
    rows
}

/// The command line as the person typed it, after a `!`; it wraps by words, since a command cut short is a command
/// misread.
fn echo_rows(command: &str, width: u16, palette: Palette) -> Vec<Line> {
    let avail = width.saturating_sub(2).max(1);
    wrap_words(&clean(command), avail)
        .into_iter()
        .enumerate()
        .map(|(place, row)| {
            let mut line = Line::styled(
                if place == 0 { "! " } else { "  " },
                palette.style(Role::Accent).bold(),
            );
            line.push_text(&row, palette.style(Role::Code));
            line
        })
        .collect()
}

/// What the command wrote: every row up to [`MAX_ROWS`], else the first [`HEAD_ROWS`], a row that says how many were left
/// out, and the rest of the room from the end.
fn output_rows(output: &str, width: u16, palette: Palette) -> Vec<Line> {
    let lines: Vec<&str> = output.lines().collect();
    let row = |text: &str| {
        let mut line = Line::styled("  ", palette.style(Role::Faint));
        let room = width.saturating_sub(2);
        line.append(&Line::styled(text, palette.style(Role::Text)).truncated(room));
        line
    };
    if lines.len() <= MAX_ROWS {
        return lines.into_iter().map(row).collect();
    }
    let tail = MAX_ROWS - HEAD_ROWS - 1;
    let left_out = lines.len() - HEAD_ROWS - tail;
    let mut rows: Vec<Line> = lines.iter().take(HEAD_ROWS).map(|text| row(text)).collect();
    let noun = if left_out == 1 { "row" } else { "rows" };
    // Words are Dim: Faint is for glyphs and rules, which a word in it would make unreadable.
    let mut cut = Line::styled("  ", palette.style(Role::Faint));
    let room = width.saturating_sub(2);
    let note = format!("… {left_out} {noun} not shown");
    // The bytes the model reads go in the row when the row has the room; a narrow screen keeps the count of rows.
    let with_bytes = format!("{note} · the model reads {} bytes", output.len());
    let said = if display_width(&with_bytes) <= room {
        with_bytes
    } else {
        note
    };
    cut.append(&Line::styled(&said, palette.style(Role::Dim)).truncated(room));
    rows.push(cut);
    rows.extend(lines.iter().skip(lines.len() - tail).map(|text| row(text)));
    rows
}

/// A row's glyph, its role, and the ending in words.
fn end_marks(end: ShellEnd) -> (&'static str, Role, String) {
    match end {
        ShellEnd::Exited { code: 0 } => ("✓ ", Role::Ok, "exit 0".to_owned()),
        ShellEnd::Exited { code } => ("✗ ", Role::Error, format!("exit {code}")),
        ShellEnd::Signaled { signal } => ("✗ ", Role::Error, format!("killed by signal {signal}")),
        ShellEnd::TimedOut { after_ms } => (
            "! ",
            Role::Error,
            format!("timed out after {}", span(after_ms)),
        ),
        ShellEnd::Cancelled => ("◌ ", Role::Dim, "cancelled".to_owned()),
    }
}

/// A timeout in words: whole seconds, or milliseconds below a second.
fn span(ms: u64) -> String {
    if ms >= 1_000 {
        crate::status::elapsed(ms)
    } else {
        format!("{ms} ms")
    }
}

/// The ending's row: `✓ exit 0  3s`. The time goes first when the row is too narrow, then the words are cut; the glyph
/// and its colour say how it ended at any width.
fn end_row(end: ShellEnd, took: Took, width: u16, palette: Palette) -> Line {
    let (glyph, role, words) = end_marks(end);
    let time = took.words();
    let with_time = format!("{words}  {time}");
    let shown = if !time.is_empty() && display_width(glyph) + display_width(&with_time) <= width {
        with_time
    } else {
        words
    };
    let tail_role = if role == Role::Ok { Role::Dim } else { role };
    let mut line = Line::styled(glyph, palette.style(role));
    line.append(
        &Line::styled(&shown, palette.style(tail_role))
            .truncated(width.saturating_sub(display_width(glyph))),
    );
    line
}
