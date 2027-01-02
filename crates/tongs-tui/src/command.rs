use crate::style::{Palette, Role, Style};
use crate::text::{Line, first_fitting};
use crate::width::{clean, display_width, exact_lines};

// PIN(2026-12-14): design value, the same bound as the edit diff's rows under a tool row (`TRANSCRIPT_DIFF_MAX_ROWS`). A
// tool row shows at most eight lines of a command, the first on the row itself; the rest is one dim count line, and the
// whole command is one key away in the inspector.
pub(crate) const COLLAPSED_LINES: usize = 8;

const MARK_CELLS: u16 = 2;
const MIN_COMMAND_ROOM: u16 = 4;

pub(crate) struct Split<'a> {
    pub(crate) first: Option<&'a str>,
    pub(crate) later: Vec<Line>,
}

pub(crate) fn body(command: &str) -> &str {
    command.strip_suffix('\n').unwrap_or(command)
}

pub(crate) fn headline(command: &str) -> String {
    match body(command).split_once('\n') {
        Some((first, _)) => format!("{first}…"),
        None => body(command).to_owned(),
    }
}

pub(crate) fn split<'a>(
    name: &str,
    command: Option<&'a str>,
    width: u16,
    palette: Palette,
) -> Split<'a> {
    let Some(command) = command else {
        return Split {
            first: None,
            later: Vec::new(),
        };
    };
    let Some((first, rest)) = body(command).split_once('\n') else {
        return Split {
            first: Some(body(command)),
            later: Vec::new(),
        };
    };
    let rest: Vec<&str> = rest.split('\n').collect();
    let column = MARK_CELLS
        .saturating_add(display_width(&clean(name)))
        .saturating_add(1)
        .min(width.saturating_sub(MIN_COMMAND_ROOM));
    let indent = Line::styled(&" ".repeat(usize::from(column)), Style::DEFAULT);
    let room = width.saturating_sub(column);
    let code = palette.style(Role::Code);
    let mut later: Vec<Line> = rest
        .iter()
        .take(COLLAPSED_LINES - 1)
        .map(|line| {
            if line.is_empty() {
                return Line::new();
            }
            let mut row = indent.clone();
            row.append(&Line::styled(&exact_lines(line), code).truncated(room));
            row
        })
        .collect();
    let hidden = (rest.len() + 1).saturating_sub(COLLAPSED_LINES);
    if hidden > 0 {
        let mut row = indent;
        row.append(&count_line(hidden, room, palette));
        later.push(row);
    }
    Split {
        first: Some(first),
        later,
    }
}

fn count_line(hidden: usize, room: u16, palette: Palette) -> Line {
    let dim = palette.style(Role::Dim);
    let noun = if hidden == 1 { "line" } else { "lines" };
    let count = format!("… +{hidden} more {noun}");
    first_fitting(
        [
            Line::styled(&format!("{count} · ctrl-x shows the call"), dim),
            Line::styled(&count, dim),
        ],
        room,
    )
}
