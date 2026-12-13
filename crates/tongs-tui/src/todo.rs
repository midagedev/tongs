//! The todo list on the screen: the list as the host tells it, whether a run is working on it, and every row it draws.
//!
//! The screen is a function of two things: the list ([`TodoList`]) and its liveness. A list is *live* while a run is
//! going and the model wrote or confirmed the list in that run; it is *resting* otherwise. The liveness is not a flag:
//! it is [`RunTodo`], a field of the running turn, so when no turn runs there is no live checklist and no moving mark
//! by construction. A live list is the checklist above the status rule ([`live_rows`]); a resting one is drawn only
//! when the person asks (`/todo`, [`listing_rows`]), its `doing` item as paused.
//!
//! What the transcript keeps is rows: the model's call that changed the list ([`written_row`]), the end of a run that
//! worked on it ([`end_row`], one row at most for every way a run ends), a person's edit ([`edit_row`]), the list
//! carried into a run ([`carried_row`]) and the nudge ([`nudged_row`]).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::event::{Mono, Stop};
use crate::status::{Motion, ember};
use crate::style::{Palette, Role};
use crate::text::Line;
use crate::width::{clean, display_width};

/// Where an item stands, as the host sends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    /// Not started.
    Pending,
    /// Being worked on: at most one item of a list.
    Doing,
    /// Finished.
    Done,
}

/// One item as the host sends it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    /// What is to be done.
    pub text: String,
    /// Where it stands.
    pub state: Mark,
}

/// Where an item that is not being worked on stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rest {
    Pending,
    Done,
}

/// An item that is not `doing`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Settled {
    text: String,
    rest: Rest,
}

impl Settled {
    /// The item's text and where it stands.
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

/// A list with two `doing` items, refused when a log or the host hands one over: the core never sends one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TwoDoing;

impl fmt::Display for TwoDoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("todo_two_doing: a todo list holds at most one doing item")
    }
}

/// The list as the screen holds it: the items before the `doing` one, the `doing` one if any, and the items after. There
/// is no place for a second `doing` item: the wire's list of items is read into this ([`TodoList::try_from`]) and a list
/// with two is refused.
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

/// How many items stand each way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) done: usize,
    pub(crate) doing: usize,
    pub(crate) pending: usize,
}

impl Counts {
    /// Every item.
    pub(crate) const fn all(self) -> usize {
        self.done + self.doing + self.pending
    }

    /// The items not done.
    pub(crate) const fn left(self) -> usize {
        self.doing + self.pending
    }
}

impl TodoList {
    /// The items in order, each with where it stands.
    pub(crate) fn rows(&self) -> impl Iterator<Item = (&str, Mark)> {
        self.before
            .iter()
            .map(Settled::row)
            .chain(self.doing.iter().map(|text| (text.as_str(), Mark::Doing)))
            .chain(self.after.iter().map(Settled::row))
    }

    /// The text of the item being worked on, if one is.
    pub(crate) fn doing(&self) -> Option<&str> {
        self.doing.as_deref()
    }

    /// How many items stand each way.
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

    /// Whether the list holds no item.
    pub(crate) fn is_empty(&self) -> bool {
        self.counts().all() == 0
    }

    /// The text of item `number` (from 1), if the list has it.
    pub(crate) fn text_of(&self, number: usize) -> Option<&str> {
        number
            .checked_sub(1)
            .and_then(|at| self.rows().nth(at))
            .map(|(text, _)| text)
    }
}

/// Whether the session lists the `todo` tool: off, no part of the list is drawn and `/todo` says it is off. The host
/// tells it when a session opens ([`TodoChange::Is`]); a log without it replays as off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoSwitch {
    /// The model has the tool; the screen draws the list.
    On,
    /// It does not.
    #[default]
    Off,
}

/// A change the person asked for with `/todo`, as the host applies it ([`crate::Effect::EditTodo`]) and says it was made
/// ([`TodoChange::Edited`]). Numbers count from 1, as `/todo` shows them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoEdit {
    /// `/todo add TEXT`: an item added at the end, pending.
    Add {
        /// Its text.
        text: String,
    },
    /// `/todo done N`: item N marked done.
    Done {
        /// The item.
        number: usize,
    },
    /// `/todo drop N`: item N taken out.
    Drop {
        /// The item.
        number: usize,
    },
    /// `/todo clear`: every item taken out.
    Clear,
}

/// What the host tells the screen of the todo list ([`crate::UiEvent::Todo`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoChange {
    /// Whether the session lists the `todo` tool, told when a session opens, before its transcript: off, no part of the
    /// todo list is drawn and `/todo` says it is off. A log without it replays as off.
    Is {
        /// On or off.
        switch: TodoSwitch,
    },
    /// The model's `todo` call set the list. The run it is in works on the list from now on: the checklist is drawn
    /// above the status rule until the run ends. A list that differs from the one before gets one row in the
    /// transcript (`✓ todo  1/4 done · doing: …`); the same list again (the model confirmed it) gets none.
    Written {
        /// The list, as the call set it.
        list: TodoList,
    },
    /// The person changed the list with `/todo` ([`crate::Effect::EditTodo`]), and the host recorded it: one dim row
    /// says what changed.
    Edited {
        /// What the person did.
        edit: TodoEdit,
        /// The list after it.
        list: TodoList,
    },
    /// The list as the journal holds it where the rows that follow start: a move to another branch replays its turns
    /// from where it parts from the path on screen, and the list there is this. It draws nothing.
    Now {
        /// The list.
        list: TodoList,
    },
    /// The model ended its turn with todo items left, and the run asked it once more (`todo_nudge: once`): one dim row.
    Nudged,
}

/// What a running turn has done with the list, and so whether the list is live: [`RunTodo::Touched`] once the model wrote
/// or confirmed it in this run. It lives in the running turn and ends with it, so no turn is no live list and no
/// carried row is said twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RunTodo {
    /// No model turn of the run has begun: a list carried into the run is said when its first begins.
    #[default]
    Entering,
    /// A model turn began and the model has not called `todo` in this run: a list carried into it rests.
    Untouched,
    /// The model wrote or confirmed the list in this run; `said` is what the run's last todo row said.
    Touched {
        /// Whether the run's last todo row already says every item is done.
        said: Said,
    },
}

/// What the last todo row of a run says of the list's end: so a run that ends with every item done does not say it twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Said {
    /// Its last row said every item is done.
    AllDone,
    /// Its last row said something else, or the run wrote no row (the model confirmed the list as it was).
    NotAllDone,
}

/// How a run ended, as the todo rows tell it: on its own, or cut off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The model ended the run: the answer is its last word.
    Finished,
    /// The run was cut off: the person stopped it, the stream or the engine failed, the model was refused, a limit was
    /// reached, or it ended any other way that is not the model's.
    Stopped,
}

impl End {
    /// How the run ended, from what the screen was told of its end: [`Stop::Done`] is the model's (a compaction that
    /// was written ends as done too), and a `Cancelled` or a `Cut` (the length or the turn limit) was cut off. The match
    /// names every way a turn can end, so one added does not compile until it has chosen its row. A refusal row (the slip
    /// and repeat limits, a run that failed) is a run cut off too: it is drawn where the refusal is, as [`End::Stopped`].
    pub(crate) fn of(stop: &Stop) -> Self {
        match stop {
            Stop::Done => Self::Finished,
            Stop::Cancelled | Stop::Cut { .. } => Self::Stopped,
        }
    }
}

/// Whether the doing row's mark is the screen's ember: the one moving mark, when no other row has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoingMark {
    /// The ember, breathing (or its reduced form).
    Ember,
    /// The ember's still form: another row carries the ember, or the person's turn holds everything still.
    Still,
}

/// Whether the checklist's doing row is on the screen: what decides whether it may carry the ember.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoingRow {
    /// The run's list is live and has a doing item, on a terminal tall enough to draw it.
    Drawn,
    /// Not.
    NotDrawn,
}

/// A terminal this many rows or fewer draws no checklist.
pub(crate) const NONE_AT: u16 = 6;
/// A terminal this many rows or fewer draws only the checklist's doing row.
pub(crate) const DOING_ONLY_AT: u16 = 12;
/// A terminal this many rows or more puts a blank row above the checklist.
pub(crate) const BLANK_FROM: u16 = 24;
/// The most rows the checklist takes.
pub(crate) const ROWS_MAX: usize = 5;

/// The cells a checklist row starts in from the left: the live rows stand in from the transcript's margin, as the hint
/// row does, so they are not read as rows that were committed.
pub(crate) const INDENT: &str = "  ";

/// The least cells a named text gets on a row (the doing item in a tool row, or in a run's `stopped` row): fewer, and
/// the part is left out rather than cut to nothing (`todo: stopped · 2 left`, `✓ todo  1/4 done`).
// PIN(2026-12-13): design value. Three characters and an ellipsis still say which item it is; two do not.
pub(crate) const TEXT_MIN: u16 = 4;

/// The cells left for a text after `lead` on a row already `head` cells wide, in `width`: `None` when fewer than
/// [`TEXT_MIN`] would show.
pub(crate) fn text_room(head: u16, lead: &str, width: u16) -> Option<u16> {
    let room = width.saturating_sub(head.saturating_add(display_width(lead)));
    (room >= TEXT_MIN).then_some(room)
}

/// How many rows the checklist would draw for `list` on a terminal `rows` high, before the layout's share: the item
/// rows it holds (at most [`ROWS_MAX`]), only the doing row at [`DOING_ONLY_AT`] rows or fewer, none at [`NONE_AT`] or
/// fewer.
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

/// The live checklist in at most `budget` rows, `width` cells wide: `✓ 2 done` (dim; the done items collapsed), the
/// doing row (its mark the ember or its still form, its text in the text tone, the one bright row), then the pending
/// items (dim) and `… N more` (dim) when they do not all fit. Within a small budget the doing row goes first, then the
/// done count, then the pending items.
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
    // The doing row first, then the done count; what is left goes to the pending items, the last of it to `… N more`
    // when they do not all fit.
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

/// The row of a model's call that changed the list: `✓ todo  1/4 done · doing: TEXT`, the doing part cut to the width
/// with `…`, or `✓ todo  4/4 done` when every item is done, `✓ todo  cleared` for an empty list.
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
    // The doing item is cut to the width, and with no room for it the row says the counts alone.
    if let Some(doing) = list.doing()
        && text_room(display_width(&line.plain()), " · doing: ", width).is_some()
    {
        line.push_text(" · doing: ", dim);
        line.push_text(&clean(doing), dim);
    }
    line.truncated(width)
}

/// What the run's last todo row says, for the list it wrote.
pub(crate) fn said_of(list: &TodoList) -> Said {
    let counts = list.counts();
    if counts.all() > 0 && counts.left() == 0 {
        Said::AllDone
    } else {
        Said::NotAllDone
    }
}

/// The one row a run that worked on the list writes when it ends, if any: with every item done, `✓ todo  4/4 done`
/// unless the run's last todo row said it already; with items left and the model ending the run, `todo: 2 left`
/// (dim); with items left and the run cut off, `todo: stopped at "TEXT" · 2 left`, or `todo: stopped · 2 left` with no
/// doing item (dim). A run that did not touch the list, and an empty list, write nothing.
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
        // The doing text gives way first and the count after it always shows: cut to the room left for it, and with no
        // room left out (`todo: stopped · 2 left`).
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

/// The row a person's edit writes: `todo: added "TEXT"`, `todo: done "TEXT"`, `todo: dropped "TEXT"` or
/// `todo: cleared` (dim). `before` is the list the edit was made to, for the text of the item it names.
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

/// The one row a run that starts with a list carried from before draws: `todo from before: 2 left · /todo shows ·
/// /todo clear drops` (dim), the hints giving way first on a narrow terminal.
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

/// The row of the nudge: `todo: 2 left · asked the model once more` (dim).
pub(crate) fn nudged_row(left: usize, width: u16, palette: Palette) -> Line {
    Line::styled(
        &format!("todo: {left} left · asked the model once more"),
        palette.style(Role::Dim),
    )
    .truncated(width)
}

/// What `/todo` draws: the whole list with numbers, `1 ✓ text` (dim) for a done item, `2 ● text` for the doing one and
/// `3 · text` for a pending one; a resting list's doing item is drawn paused, its mark dim and `(stopped)` after it.
/// An empty list is one dim row; a switch that is off is one dim row that says so.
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

/// Whether a list is being worked on: the run going now wrote or confirmed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Liveness {
    /// A run is going and the model wrote or confirmed the list in it.
    Live,
    /// Everything else.
    Resting,
}

#[cfg(test)]
mod tests;
