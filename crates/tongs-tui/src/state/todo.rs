//! The state's side of the todo list: what each todo event does to the list, the running turn and the transcript, and
//! what `/todo` answers. The rows themselves are drawn in [`crate::todo`].

use super::mode::{Mode, Run};
use super::{Last, State};
use crate::msg::Effect;
use crate::show::{Row, ShowKey};
use crate::slash::Name;
use crate::todo::{
    self, DoingRow, End, Liveness, NONE_AT, RunTodo, TodoChange, TodoEdit, TodoList, TodoSwitch,
};

/// What the state holds of the list: whether the session has the tool, and the list as the host last told it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Todo {
    /// Whether the session lists the `todo` tool ([`TodoChange::Is`]).
    pub(crate) switch: TodoSwitch,
    /// The list.
    pub(crate) list: TodoList,
}

/// What `/todo` was asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TodoAsk {
    /// `/todo`: show the list.
    Show,
    /// `/todo add TEXT`, `done N`, `drop N` or `clear`.
    Edit(TodoEdit),
}

/// Reads what follows `/todo`: nothing, `add TEXT`, `done N`, `drop N` or `clear`. A refusal names what it takes.
pub(crate) fn ask_of(rest: Option<&str>) -> Result<TodoAsk, (String, String)> {
    let usage = || {
        (
            format!(
                "/todo takes add TEXT, done N, drop N or clear (got `{}`)",
                rest.unwrap_or("")
            ),
            "type /todo alone to see the list and its numbers".to_owned(),
        )
    };
    let Some(rest) = rest.map(str::trim).filter(|rest| !rest.is_empty()) else {
        return Ok(TodoAsk::Show);
    };
    let (word, after) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(word, after)| (word, after.trim()));
    let number = |after: &str| {
        after
            .parse::<usize>()
            .ok()
            .filter(|number| *number > 0)
            .ok_or_else(|| {
                (
                    format!("/todo {word} takes the number of an item (got `{after}`)"),
                    "type /todo alone to see the list and its numbers".to_owned(),
                )
            })
    };
    match word {
        "add" if !after.is_empty() => Ok(TodoAsk::Edit(TodoEdit::Add {
            text: after.to_owned(),
        })),
        "add" => Err((
            "/todo add takes the item's text".to_owned(),
            "type /todo add and what is to be done".to_owned(),
        )),
        "done" => number(after).map(|number| TodoAsk::Edit(TodoEdit::Done { number })),
        "drop" => number(after).map(|number| TodoAsk::Edit(TodoEdit::Drop { number })),
        "clear" if after.is_empty() => Ok(TodoAsk::Edit(TodoEdit::Clear)),
        _ => Err(usage()),
    }
}

impl State {
    /// What the host told of the list.
    pub(super) fn todo_changed(&mut self, change: TodoChange) {
        match change {
            TodoChange::Is { switch } => self.todo.switch = switch,
            TodoChange::Written { list } => self.todo_written(list),
            TodoChange::Edited { edit, list } => self.todo_edited(&edit, list),
            TodoChange::Now { list } => self.todo.list = list,
            TodoChange::Nudged => self.todo_nudged(),
        }
    }

    /// A model turn starts, live: the run's first says a list carried into it with items left (one dim row); the
    /// run's later turns say nothing of it.
    pub(super) fn turn_started(&mut self) {
        self.step_over_edit(Mode::begin);
        self.turn_begun();
    }

    /// A past turn is drawn again: a restored run's first says the carried list as the live one did.
    pub(super) fn turn_restored(&mut self) {
        self.step(Mode::restore);
        self.turn_begun();
    }

    /// The running turn's first model turn began ([`RunTodo::Entering`]): a list carried into the run is said once. From
    /// here the list rests until the model sends it, and a run with no model turn (a shell line) says nothing.
    fn turn_begun(&mut self) {
        let entering = self.mode.run_mut().is_some_and(|run| {
            let entering = run.todo == RunTodo::Entering;
            if entering {
                run.todo = RunTodo::Untouched;
            }
            entering
        });
        if entering {
            self.todo_carried();
        }
    }

    /// The list the running turn is working on, when the checklist is to be drawn: a run going now in which the model
    /// wrote or confirmed the list, with the tool on and the checklist not hidden (`show.todo`). While a card waits for
    /// the person it is not drawn: the card is the one thing to read, and the checklist comes back with the run.
    pub(crate) fn live_todo(&self) -> Option<&TodoList> {
        let run = self.mode.run()?;
        let shown = run.card().is_none()
            && self.todo.switch == TodoSwitch::On
            && self.show.row(ShowKey::Todo) == Row::Shown
            && run.todo_live() == Liveness::Live;
        shown.then_some(&self.todo.list)
    }

    /// Whether the checklist's doing row is on the screen, for which row carries the ember.
    pub(crate) fn doing_row(&self) -> DoingRow {
        match self.live_todo() {
            Some(list) if list.doing().is_some() && self.rows > NONE_AT => DoingRow::Drawn,
            Some(_) | None => DoingRow::NotDrawn,
        }
    }

    /// The model's call set `list`: the running turn works on it from now on, and a list that differs from the one before
    /// gets its row (`✓ todo  1/4 done · doing: …`). The same list again is the model confirming it: no row.
    fn todo_written(&mut self, list: TodoList) {
        let changed = list != self.todo.list;
        let said = todo::said_of(&list);
        if let Some(run) = self.mode.run_mut() {
            run.todo = match (changed, run.todo) {
                (true, RunTodo::Entering | RunTodo::Untouched | RunTodo::Touched { .. }) => {
                    RunTodo::Touched { said }
                }
                (false, touched @ RunTodo::Touched { .. }) => touched,
                (false, RunTodo::Entering | RunTodo::Untouched) => RunTodo::Touched {
                    said: todo::Said::NotAllDone,
                },
            };
        }
        if changed && self.todo.switch == TodoSwitch::On {
            let row = todo::written_row(&list, self.cols, self.palette);
            self.card_follows();
            self.push_lines([row]);
        }
        self.todo.list = list;
    }

    /// The person's change was recorded: one dim row says what changed.
    fn todo_edited(&mut self, edit: &TodoEdit, list: TodoList) {
        let row = todo::edit_row(edit, &self.todo.list, self.cols, self.palette);
        self.todo.list = list;
        if self.todo.switch == TodoSwitch::On {
            self.put_notice(vec![row]);
        }
    }

    /// A run starts with the list carried into it: with items left, one dim row (`todo from before: …`), unless the
    /// person hides it. The list rests until the model calls `todo` in this run; a run that never does says nothing more
    /// of it.
    fn todo_carried(&mut self) {
        let left = self.todo.list.counts().left();
        if self.todo.switch == TodoSwitch::Off
            || self.show.row(ShowKey::Todo) == Row::Hidden
            || left == 0
        {
            return;
        }
        let row = todo::carried_row(left, self.cols, self.palette);
        self.card_follows();
        self.push_lines([row]);
    }

    /// The run asked the model once more about the items left: one dim row.
    fn todo_nudged(&mut self) {
        if self.todo.switch == TodoSwitch::Off {
            return;
        }
        let row = todo::nudged_row(self.todo.list.counts().left(), self.cols, self.palette);
        self.card_follows();
        self.push_lines([row]);
    }

    /// A run that ended `end` with `run` its todo state: the checklist went with the run, and at most one row says where
    /// the list stands ([`todo::end_row`]).
    pub(super) fn todo_ended(&mut self, run: RunTodo, end: End) {
        if self.todo.switch == TodoSwitch::Off {
            return;
        }
        if let Some(row) = todo::end_row(&self.todo.list, run, end, self.cols, self.palette) {
            self.card_follows();
            self.push_lines([row]);
            self.last = Last::Card;
        }
    }

    /// `/todo` with what followed it: the list drawn with its numbers, or a change asked of the host (refused while a
    /// run is going, when the tool is off, or for words it does not take).
    pub(super) fn todo_command(
        &mut self,
        rest: Option<&str>,
    ) -> Result<Vec<Effect>, (String, String)> {
        let ask = ask_of(rest)?;
        match (ask, self.todo.switch) {
            (TodoAsk::Show, switch) => {
                let live = self.mode.run().map_or(Liveness::Resting, Run::todo_live);
                let rows =
                    todo::listing_rows(&self.todo.list, switch, live, self.cols, self.palette);
                self.put_notice(rows);
                Ok(Vec::new())
            }
            (TodoAsk::Edit(_), TodoSwitch::Off) => Err((
                "todo: the todo list is off in this session".to_owned(),
                "set todo = on in the config file and start a new session".to_owned(),
            )),
            (TodoAsk::Edit(_), TodoSwitch::On) if self.is_running() => Err((
                format!("/{} changes the list between runs", Name::Todo.word()),
                "wait for the run to end, or press Esc to stop it".to_owned(),
            )),
            (TodoAsk::Edit(edit), TodoSwitch::On) => Ok(vec![Effect::EditTodo { edit }]),
        }
    }
}

#[cfg(test)]
mod tests;
