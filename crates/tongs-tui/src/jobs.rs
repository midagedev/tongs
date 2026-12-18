use crate::event::JobLine;
use crate::style::{Palette, Role};
use crate::text::Line;

#[derive(Clone, Debug, Default)]
pub(crate) struct JobsSeen {
    rows: Vec<JobLine>,
}

impl JobsSeen {
    pub(crate) fn told(&mut self, lines: Vec<JobLine>) {
        self.rows = lines;
    }

    pub(crate) fn running(&self) -> impl Iterator<Item = &JobLine> {
        self.rows.iter().filter(|line| line.end.is_none())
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
