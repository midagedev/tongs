//! The todo list between the core and the chat's screen: the core's list and edits in the UI's words, and the list a
//! `todo` call's arguments hold, read by the same parser the tool runs.

use std::sync::Arc;

use tongs_core::entry::Entry;
use tongs_core::events::Refusal;
use tongs_core::run::SessionError;
use tongs_core::todo::{self, Number, Progress, Standing, TodoEdit, TodoList};
use tongs_core::tree::Tree;
use tongs_tui::{Mark, TodoChange, TodoItem, UiEvent};

use super::map::refusal_texts;

/// Whether the chat draws a `todo` call as the list it set (the chat) or as any tool call (`tongs run`, which draws
/// no checklist).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TodoCalls {
    /// A call that set the list is one [`UiEvent::Todo`] with a [`TodoChange::Written`]; a call that failed is a tool
    /// row as any.
    Listed,
    /// Every `todo` call is a tool row, as any call is.
    #[default]
    AsCalls,
}

/// The core's list in the UI's words. `None` never happens: a core list holds one `doing` item at most, which is the
/// one thing the UI's list refuses; the caller then draws nothing rather than a list that is not the core's.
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

/// The list a `todo` call's `arguments` set, in the UI's words, when they make one.
pub(crate) fn listed(arguments: &str) -> Option<tongs_tui::TodoList> {
    TodoList::parse(arguments).ok().as_ref().and_then(ui_list)
}

/// Whether `tool` is the `todo` tool.
pub(crate) fn is_todo(tool: &str) -> bool {
    tool == todo::TOOL
}

/// The core's edit in the UI's words.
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

/// The UI's edit in the core's words; `None` for item 0, which `/todo` never sends (it counts from 1).
pub(crate) fn core_edit(edit: &tongs_tui::TodoEdit) -> Option<TodoEdit> {
    Some(match edit {
        tongs_tui::TodoEdit::Add { text } => TodoEdit::Add(text.clone()),
        tongs_tui::TodoEdit::Done { number } => TodoEdit::Done(Number::new(*number)?),
        tongs_tui::TodoEdit::Drop { number } => TodoEdit::Drop(Number::new(*number)?),
        tongs_tui::TodoEdit::Clear => TodoEdit::Clear,
    })
}

/// The list as the screen holds it at the end of `path` (root first), where a replay of the entries after it starts.
/// Empty where the core's list cannot be drawn, which never happens ([`ui_list`]).
pub(crate) fn now_list(tree: &Tree, path: &[Arc<Entry>]) -> tongs_tui::TodoList {
    ui_list(Standing::on_path(tree, path).list()).unwrap_or_default()
}

/// What the UI is told when the person's change was recorded (`edit` and the list after it) or refused (why, by name).
pub(crate) fn edited_event(edited: Result<(TodoEdit, TodoList), SessionError>) -> UiEvent {
    match edited.map(|(edit, list)| (edit, ui_list(&list))) {
        Ok((edit, Some(list))) => UiEvent::Todo {
            change: TodoChange::Edited {
                edit: ui_edit(&edit),
                list,
            },
        },
        // Never: see [`ui_list`]. The journal holds the change; the screen says it cannot draw it.
        Ok((_, None)) => UiEvent::TodoRefused {
            reason: "todo_unshown: the change was recorded and the list cannot be drawn".to_owned(),
            next_step: "type /todo to see the list".to_owned(),
        },
        // The refusal's own words, as every row of the grammar `<name>: <what> — <next step>` is drawn.
        Err(error) => {
            let (reason, next_step) = refusal_texts(&Refusal::of(&error));
            UiEvent::TodoRefused { reason, next_step }
        }
    }
}
