use crate::cards::Took;
use crate::event::ShellEnd;
use crate::style::{Palette, Role};
use crate::text::Line;
use crate::width::{Long, clean, display_width, exact, wrap_exact};

// PIN(2026-12-11): design values. A command's output is for a glance, and the whole of it is in the journal and in what
// the model reads: sixteen rows are two thirds of a 24-row screen, which leaves the composer and the status in view
// after them. The head is longer than the tail (8 and 7) because the first lines say what ran and the last say how it
// ended, and one row says how many were left out.
const MAX_ROWS: usize = 16;
const HEAD_ROWS: usize = 8;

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

fn echo_rows(command: &str, width: u16, palette: Palette) -> Vec<Line> {
    let avail = width.saturating_sub(2).max(1);
    wrap_exact(&clean(&exact(command)), avail, Long::OnItsOwnRow)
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
    let mut cut = Line::styled("  ", palette.style(Role::Faint));
    let room = width.saturating_sub(2);
    let note = format!("… {left_out} {noun} not shown");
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

fn span(ms: u64) -> String {
    if ms >= 1_000 {
        crate::status::elapsed(ms)
    } else {
        format!("{ms} ms")
    }
}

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
