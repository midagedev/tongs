use super::mode::{Mode, Run};
use super::{Last, State};
use crate::msg::Effect;
use crate::show::{Row, ShowKey};
use crate::slash::Name;
use crate::todo::{
    self, DoingRow, End, Liveness, NONE_AT, RunTodo, TodoChange, TodoEdit, TodoList, TodoSwitch,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Todo {
    pub(crate) switch: TodoSwitch,
    pub(crate) list: TodoList,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TodoAsk {
    Show,
    Edit(TodoEdit),
}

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
    pub(super) fn todo_changed(&mut self, change: TodoChange) {
        match change {
            TodoChange::Is { switch } => self.todo.switch = switch,
            TodoChange::Written { list } => self.todo_written(list),
            TodoChange::Edited { edit, list } => self.todo_edited(&edit, list),
            TodoChange::Now { list } => self.todo.list = list,
            TodoChange::Nudged => self.todo_nudged(),
        }
    }

    pub(super) fn turn_started(&mut self) {
        self.step_over_edit(Mode::begin);
        self.turn_begun();
    }

    pub(super) fn turn_restored(&mut self) {
        self.step(Mode::restore);
        self.turn_begun();
    }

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

    pub(crate) fn live_todo(&self) -> Option<&TodoList> {
        let run = self.mode.run()?;
        let shown = run.card().is_none()
            && self.todo.switch == TodoSwitch::On
            && self.show.row(ShowKey::Todo) == Row::Shown
            && run.todo_live() == Liveness::Live;
        shown.then_some(&self.todo.list)
    }

    pub(crate) fn doing_row(&self) -> DoingRow {
        match self.live_todo() {
            Some(list) if list.doing().is_some() && self.rows > NONE_AT => DoingRow::Drawn,
            Some(_) | None => DoingRow::NotDrawn,
        }
    }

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

    fn todo_edited(&mut self, edit: &TodoEdit, list: TodoList) {
        let row = todo::edit_row(edit, &self.todo.list, self.cols, self.palette);
        self.todo.list = list;
        if self.todo.switch == TodoSwitch::On {
            self.put_notice(vec![row]);
        }
    }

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

    fn todo_nudged(&mut self) {
        if self.todo.switch == TodoSwitch::Off {
            return;
        }
        let row = todo::nudged_row(self.todo.list.counts().left(), self.cols, self.palette);
        self.card_follows();
        self.push_lines([row]);
    }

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
