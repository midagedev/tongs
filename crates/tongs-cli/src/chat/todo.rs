use std::sync::Arc;

use tongs_core::entry::Entry;
use tongs_core::events::Refusal;
use tongs_core::run::SessionError;
use tongs_core::todo::{self, Number, Progress, Standing, TodoEdit, TodoList};
use tongs_core::tree::Tree;
use tongs_tui::{Mark, TodoChange, TodoItem, UiEvent};

use super::map::{named_last, refusal_texts};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TodoCalls {
    Listed,
    #[default]
    AsCalls,
}

pub(crate) fn ui_list(list: &TodoList) -> Option<tongs_tui::TodoList> {
    let items: Vec<TodoItem> = list
        .rows()
        .map(|row| TodoItem {
            text: row.text.to_owned(),
            state: match row.state {
                Progress::Pending => Mark::Pending,
                Progress::Doing => Mark::Doing,
                Progress::Done => Mark::Done,
            },
        })
        .collect();
    tongs_tui::TodoList::try_from(items).ok()
}

pub(crate) fn listed(arguments: &str) -> Option<tongs_tui::TodoList> {
    TodoList::parse(arguments).ok().as_ref().and_then(ui_list)
}

pub(crate) fn is_todo(tool: &str) -> bool {
    tool == todo::TOOL
}

pub(crate) fn ui_edit(edit: &TodoEdit) -> tongs_tui::TodoEdit {
    match edit {
        TodoEdit::Add(text) => tongs_tui::TodoEdit::Add { text: text.clone() },
        TodoEdit::Done(number) => tongs_tui::TodoEdit::Done {
            number: number.get(),
        },
        TodoEdit::Drop(number) => tongs_tui::TodoEdit::Drop {
            number: number.get(),
        },
        TodoEdit::Clear => tongs_tui::TodoEdit::Clear,
    }
}

pub(crate) fn core_edit(edit: &tongs_tui::TodoEdit) -> Option<TodoEdit> {
    Some(match edit {
        tongs_tui::TodoEdit::Add { text } => TodoEdit::Add(text.clone()),
        tongs_tui::TodoEdit::Done { number } => TodoEdit::Done(Number::new(*number)?),
        tongs_tui::TodoEdit::Drop { number } => TodoEdit::Drop(Number::new(*number)?),
        tongs_tui::TodoEdit::Clear => TodoEdit::Clear,
    })
}

pub(crate) fn now_list(tree: &Tree, path: &[Arc<Entry>]) -> tongs_tui::TodoList {
    ui_list(Standing::on_path(tree, path).list()).unwrap_or_default()
}

pub(crate) fn edited_event(edited: Result<(TodoEdit, TodoList), SessionError>) -> UiEvent {
    match edited.map(|(edit, list)| (edit, ui_list(&list))) {
        Ok((edit, Some(list))) => UiEvent::Todo {
            change: TodoChange::Edited {
                edit: ui_edit(&edit),
                list,
            },
        },
        Ok((_, None)) => UiEvent::TodoRefused {
            reason: named_last(
                "the change was recorded and the list cannot be drawn",
                "todo_unshown",
            ),
            next_step: "type /todo to see the list".to_owned(),
        },
        Err(error) => {
            let (reason, next_step) = refusal_texts(&Refusal::of(&error));
            UiEvent::TodoRefused { reason, next_step }
        }
    }
}
