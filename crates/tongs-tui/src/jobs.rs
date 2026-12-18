use crate::event::{JobLine, Mono};
use crate::status::elapsed;
use crate::style::{Palette, Role, Style};
use crate::text::Line;
use crate::todo::{INDENT, NONE_AT, TEXT_MIN};
use crate::width::{clean, display_width, truncate_boundary};

// PIN(2026-12-18): design value. Three rows name what runs without taking a 24-row screen's transcript; `/jobs` has
// the rest, and the status rule counts them all.
const ROWS_MAX: usize = 3;

#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub(crate) line: JobLine,
    pub(crate) since: Mono,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct JobsSeen {
    rows: Vec<Seen>,
}

impl JobsSeen {
    pub(crate) fn told(&mut self, lines: Vec<JobLine>, now: Mono) {
        self.rows = lines
            .into_iter()
            .map(|line| Seen {
                since: Mono(now.0.saturating_sub(line.ran_ms)),
                line,
            })
            .collect();
    }

    pub(crate) fn running(&self) -> impl Iterator<Item = &Seen> {
        self.rows.iter().filter(|seen| seen.line.end.is_none())
    }

    pub(crate) fn to_next_second(&self, now: Mono) -> Option<u64> {
        self.running()
            .map(|seen| 1_000 - now.since(seen.since) % 1_000)
            .min()
    }
}

pub(crate) fn count_badge(running: usize, palette: Palette) -> Option<Line> {
    let noun = if running == 1 { "job" } else { "jobs" };
    (running > 0).then(|| {
        let mut line = Line::styled(&running.to_string(), palette.style(Role::Text));
        line.push_text(" ", palette.style(Role::Dim));
        line.push_text(noun, palette.style(Role::Dim));
        line
    })
}

pub(crate) fn wanted_rows(running: usize, rows: u16) -> usize {
    if rows <= NONE_AT {
        0
    } else {
        running.min(ROWS_MAX)
    }
}

pub(crate) fn live_rows(
    jobs: &JobsSeen,
    budget: usize,
    now: Mono,
    mark: (&str, Style),
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let running: Vec<&Seen> = jobs.running().collect();
    let more = running.len().saturating_sub(budget);
    let shown = if more > 0 {
        budget.saturating_sub(1)
    } else {
        budget
    };
    let mut rows: Vec<Line> = running
        .iter()
        .take(shown)
        .map(|seen| live_row(seen, now, mark, width, palette))
        .collect();
    if more > 0 && budget > 0 {
        let more = running.len() - shown;
        let words = format!("{INDENT}… {more} more · /jobs");
        rows.push(Line::styled(&words, palette.style(Role::Dim)).truncated(width));
    }
    rows
}

fn live_row(seen: &Seen, now: Mono, mark: (&str, Style), width: u16, palette: Palette) -> Line {
    let (text, dim) = (palette.style(Role::Text), palette.style(Role::Dim));
    let mut line = Line::styled(INDENT, text);
    line.push_text(mark.0, mark.1);
    line.push_text(&format!(" [{}] ", seen.line.number), text);
    let time = elapsed(now.since(seen.since));
    let command = clean(seen.line.command.lines().next().unwrap_or_default());
    let room = width.saturating_sub(line.width() + 3 + display_width(&time));
    if room < TEXT_MIN {
        line.push_text(&time, dim);
        return line.truncated(width);
    }
    let command = truncate_boundary(&command, room);
    let left = room - display_width(&command);
    line.push_text(&command, text);
    line.push_text(" · ", palette.style(Role::Faint));
    line.push_text(&time, dim);
    let last = clean(seen.line.last.trim());
    if !last.is_empty() && left >= TEXT_MIN + 3 {
        line.push_text(" · ", palette.style(Role::Faint));
        line.push_text(&truncate_boundary(&last, left - 3), dim);
    }
    line
}
