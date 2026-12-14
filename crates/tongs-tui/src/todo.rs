use std::fmt;

use serde::{Deserialize, Serialize};

use crate::event::{Mono, Stop};
use crate::status::{Motion, ember};
use crate::style::{Palette, Role};
use crate::text::Line;
use crate::width::{clean, display_width};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    Pending,
    Doing,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub text: String,
    pub state: Mark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rest {
    Pending,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Settled {
    text: String,
    rest: Rest,
}

impl Settled {
    fn row(&self) -> (&str, Mark) {
        (
            self.text.as_str(),
            match self.rest {
                Rest::Pending => Mark::Pending,
                Rest::Done => Mark::Done,
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TwoDoing;

impl fmt::Display for TwoDoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("todo_two_doing: a todo list holds at most one doing item")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<TodoItem>", into = "Vec<TodoItem>")]
pub struct TodoList {
    before: Vec<Settled>,
    doing: Option<String>,
    after: Vec<Settled>,
}

impl TryFrom<Vec<TodoItem>> for TodoList {
    type Error = TwoDoing;

    fn try_from(items: Vec<TodoItem>) -> Result<Self, TwoDoing> {
        let mut list = TodoList::default();
        for item in items {
            let rest = match item.state {
                Mark::Pending => Rest::Pending,
                Mark::Done => Rest::Done,
                Mark::Doing => {
                    if list.doing.is_some() {
                        return Err(TwoDoing);
                    }
                    list.doing = Some(item.text);
                    continue;
                }
            };
            let settled = Settled {
                text: item.text,
                rest,
            };
            if list.doing.is_some() {
                list.after.push(settled);
            } else {
                list.before.push(settled);
            }
        }
        Ok(list)
    }
}

impl From<TodoList> for Vec<TodoItem> {
    fn from(list: TodoList) -> Self {
        list.rows()
            .map(|(text, state)| TodoItem {
                text: text.to_owned(),
                state,
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) done: usize,
    pub(crate) doing: usize,
    pub(crate) pending: usize,
}

impl Counts {
    pub(crate) const fn all(self) -> usize {
        self.done + self.doing + self.pending
    }

    pub(crate) const fn left(self) -> usize {
        self.doing + self.pending
    }
}

impl TodoList {
    pub(crate) fn rows(&self) -> impl Iterator<Item = (&str, Mark)> {
        self.before
            .iter()
            .map(Settled::row)
            .chain(self.doing.iter().map(|text| (text.as_str(), Mark::Doing)))
            .chain(self.after.iter().map(Settled::row))
    }

    pub(crate) fn doing(&self) -> Option<&str> {
        self.doing.as_deref()
    }

    pub(crate) fn counts(&self) -> Counts {
        self.rows()
            .fold(Counts::default(), |mut counts, (_, mark)| {
                match mark {
                    Mark::Done => counts.done += 1,
                    Mark::Doing => counts.doing += 1,
                    Mark::Pending => counts.pending += 1,
                }
                counts
            })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.counts().all() == 0
    }

    pub(crate) fn text_of(&self, number: usize) -> Option<&str> {
        number
            .checked_sub(1)
            .and_then(|at| self.rows().nth(at))
            .map(|(text, _)| text)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoSwitch {
    On,
    #[default]
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoEdit {
    Add { text: String },
    Done { number: usize },
    Drop { number: usize },
    Clear,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoChange {
    Is { switch: TodoSwitch },
    Written { list: TodoList },
    Edited { edit: TodoEdit, list: TodoList },
    Now { list: TodoList },
    Nudged,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RunTodo {
    #[default]
    Entering,
    Untouched,
    Touched {
        said: Said,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Said {
    AllDone,
    NotAllDone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Finished,
    Stopped,
}

impl End {
    pub(crate) fn of(stop: &Stop) -> Self {
        match stop {
            Stop::Done => Self::Finished,
            Stop::Cancelled | Stop::Cut { .. } => Self::Stopped,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoingMark {
    Ember,
    Still,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoingRow {
    Drawn,
    NotDrawn,
}

pub(crate) const NONE_AT: u16 = 6;
pub(crate) const DOING_ONLY_AT: u16 = 12;
pub(crate) const BLANK_FROM: u16 = 24;
pub(crate) const ROWS_MAX: usize = 5;

pub(crate) const INDENT: &str = "  ";

// PIN(2026-12-13): design value. Three characters and an ellipsis still say which item it is; two do not.
pub(crate) const TEXT_MIN: u16 = 4;

pub(crate) fn text_room(head: u16, lead: &str, width: u16) -> Option<u16> {
    let room = width.saturating_sub(head.saturating_add(display_width(lead)));
    (room >= TEXT_MIN).then_some(room)
}

pub(crate) fn wanted_rows(list: &TodoList, rows: u16) -> usize {
    if rows <= NONE_AT || list.is_empty() {
        return 0;
    }
    if rows <= DOING_ONLY_AT {
        return usize::from(list.doing().is_some());
    }
    let counts = list.counts();
    let collapsed = usize::from(counts.done > 0);
    (collapsed + counts.doing + counts.pending).min(ROWS_MAX)
}

pub(crate) fn live_rows(
    list: &TodoList,
    budget: usize,
    width: u16,
    mark: DoingMark,
    now: Mono,
    motion: Motion,
    palette: Palette,
) -> Vec<Line> {
    if budget == 0 {
        return Vec::new();
    }
    let counts = list.counts();
    let dim = palette.style(Role::Dim);
    let text_style = palette.style(Role::Text);
    let doing = list.doing().map(|text| {
        let (glyph, glyph_style) = match mark {
            DoingMark::Ember => ember(now, motion, palette),
            DoingMark::Still => ("●", text_style),
        };
        let mut line = Line::styled(INDENT, text_style);
        line.push_text(glyph, glyph_style);
        line.push_text(" ", text_style);
        line.push_text(&clean(text), text_style);
        line.truncated(width)
    });
    let done = (counts.done > 0).then(|| {
        let mut line = Line::styled(INDENT, dim);
        line.push_text("✓", dim);
        line.push_text(&format!(" {} done", counts.done), dim);
        line.truncated(width)
    });
    let pending: Vec<&str> = list
        .rows()
        .filter(|(_, state)| *state == Mark::Pending)
        .map(|(text, _)| text)
        .collect();
    let mut room = budget;
    let doing_row = doing.filter(|_| {
        let fits = room > 0;
        room = room.saturating_sub(1);
        fits
    });
    let done_row = done.filter(|_| {
        let fits = room > 0;
        room = room.saturating_sub(1);
        fits
    });
    let (shown, more) = if pending.len() <= room {
        (pending.len(), 0)
    } else {
        let shown = room.saturating_sub(1);
        (shown, pending.len() - shown)
    };
    let mut rows: Vec<Line> = done_row.into_iter().chain(doing_row).collect();
    for text in pending.iter().take(shown) {
        let mut line = Line::styled(INDENT, dim);
        line.push_text("·", dim);
        line.push_text(" ", dim);
        line.push_text(&clean(text), dim);
        rows.push(line.truncated(width));
    }
    if more > 0 && room > 0 {
        rows.push(Line::styled(&format!("… {more} more"), dim).truncated(width));
    }
    rows
}

pub(crate) fn written_row(list: &TodoList, width: u16, palette: Palette) -> Line {
    let counts = list.counts();
    let mut line = Line::styled("✓ ", palette.style(Role::Ok));
    line.push_text("todo", palette.style(Role::Text).bold());
    let words = if counts.all() == 0 {
        "  cleared".to_owned()
    } else {
        format!("  {}/{} done", counts.done, counts.all())
    };
    let dim = palette.style(Role::Dim);
    line.push_text(&words, dim);
    if let Some(doing) = list.doing()
        && text_room(display_width(&line.plain()), " · doing: ", width).is_some()
    {
        line.push_text(" · doing: ", dim);
        line.push_text(&clean(doing), dim);
    }
    line.truncated(width)
}

pub(crate) fn said_of(list: &TodoList) -> Said {
    let counts = list.counts();
    if counts.all() > 0 && counts.left() == 0 {
        Said::AllDone
    } else {
        Said::NotAllDone
    }
}

pub(crate) fn end_row(
    list: &TodoList,
    run: RunTodo,
    end: End,
    width: u16,
    palette: Palette,
) -> Option<Line> {
    let said = match run {
        RunTodo::Entering | RunTodo::Untouched => return None,
        RunTodo::Touched { said } => said,
    };
    let counts = list.counts();
    if counts.all() == 0 {
        return None;
    }
    let left = counts.left();
    let dim = palette.style(Role::Dim);
    if left == 0 {
        return match said {
            Said::AllDone => None,
            Said::NotAllDone => Some(written_row(list, width, palette)),
        };
    }
    let text = match (end, list.doing()) {
        (End::Finished, _) => format!("todo: {left} left"),
        (End::Stopped, Some(doing)) => {
            let head = "todo: stopped at \"";
            let tail = format!("\" · {left} left");
            match text_room(display_width(head), &tail, width) {
                Some(room) => {
                    let cut = Line::styled(&clean(doing), dim).truncated(room).plain();
                    format!("{head}{cut}{tail}")
                }
                None => format!("todo: stopped · {left} left"),
            }
        }
        (End::Stopped, None) => format!("todo: stopped · {left} left"),
    };
    Some(Line::styled(&text, dim).truncated(width))
}

pub(crate) fn edit_row(edit: &TodoEdit, before: &TodoList, width: u16, palette: Palette) -> Line {
    let named = |number: usize| {
        before.text_of(number).map_or_else(
            || format!("item {number}"),
            |text| format!("\"{}\"", clean(text)),
        )
    };
    let text = match edit {
        TodoEdit::Add { text } => format!("todo: added \"{}\"", clean(text)),
        TodoEdit::Done { number } => format!("todo: done {}", named(*number)),
        TodoEdit::Drop { number } => format!("todo: dropped {}", named(*number)),
        TodoEdit::Clear => "todo: cleared".to_owned(),
    };
    Line::styled(&text, palette.style(Role::Dim)).truncated(width)
}

pub(crate) fn carried_row(left: usize, width: u16, palette: Palette) -> Line {
    let forms = [
        format!("todo from before: {left} left · /todo shows · /todo clear drops"),
        format!("todo from before: {left} left · /todo shows"),
        format!("todo from before: {left} left"),
    ];
    let dim = palette.style(Role::Dim);
    let fitting = forms
        .iter()
        .find(|form| display_width(form) <= width)
        .or_else(|| forms.last())
        .map_or("", String::as_str);
    Line::styled(fitting, dim).truncated(width)
}

pub(crate) fn nudged_row(left: usize, width: u16, palette: Palette) -> Line {
    Line::styled(
        &format!("todo: {left} left · asked the model once more"),
        palette.style(Role::Dim),
    )
    .truncated(width)
}

pub(crate) fn listing_rows(
    list: &TodoList,
    switch: TodoSwitch,
    live: Liveness,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let dim = palette.style(Role::Dim);
    match switch {
        TodoSwitch::Off => {
            return vec![
                Line::styled(
                    "todo: off — set todo = on in the config file to use it",
                    dim,
                )
                .truncated(width),
            ];
        }
        TodoSwitch::On => {}
    }
    if list.is_empty() {
        return vec![Line::styled("todo: the list is empty", dim).truncated(width)];
    }
    let digits = list.counts().all().to_string().len();
    list.rows()
        .enumerate()
        .map(|(at, (text, mark))| {
            let number = format!("{:>digits$} ", at + 1);
            let (glyph, glyph_style, text_style, after) = match (mark, live) {
                (Mark::Done, _) => ("✓ ", dim, dim, ""),
                (Mark::Pending, _) => ("· ", dim, dim, ""),
                (Mark::Doing, Liveness::Live) => (
                    "● ",
                    palette.style(Role::Text),
                    palette.style(Role::Text),
                    "",
                ),
                (Mark::Doing, Liveness::Resting) => {
                    ("● ", dim, palette.style(Role::Text), " (stopped)")
                }
            };
            let mut row = Line::styled(&number, dim);
            row.push_text(glyph, glyph_style);
            row.push_text(&clean(text), text_style);
            row.push_text(after, dim);
            row.truncated(width)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Liveness {
    Live,
    Resting,
}

#[cfg(test)]
mod tests;
