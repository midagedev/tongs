//! The todo list: the short plan the model keeps of a task, and the person edits too, as the journal holds it.
//!
//! The model sends the whole list in every call of the `todo` tool ([`crate::tools::TodoTool`]): a list replaces the one
//! before it, never patches it. A person changes it with `/todo` in the chat, and each change is a `todo` side entry
//! ([`crate::entry::TodoEntry`]) holding what they did and the whole list after it. There is no store beside the
//! journal: the list now is the last list-changing entry on the path the session is on ([`Standing::on_path`]), so a
//! reopened session and a branch find the list they had, and a branch from before the list has none.
//!
//! The limits are constants with this module as their one owner ([`ITEMS_MAX`], [`TEXT_MAX`]), and a list over one is
//! refused by name with the limit in its text ([`TodoError`]), never cut. That at most one item is `doing` is held by the
//! type: a [`TodoList`] cannot be built with two, and the call that sends two is refused.
//!
//! What the model is shown of the list, beside its own calls, is three blocks at the tail of a request, each at most once
//! for a change of the list ([`Standing::due`], [`Since`]): after a summary, where the summary's text is assembled
//! ([`restate_after_summary`]); at the first message of a run that carries a list with items left
//! ([`Due::Carried`]); and at the first message after the person changed it ([`Due::Edited`]).

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::entry::{Entry, EntryBody, NOTE_LEAD, NoteEntry, NoteKind, TodoEntry, ToolResult, Why};
use crate::ids::EntryId;
use crate::tree::Tree;

/// The tool's name, the one place it is written.
pub const TOOL: &str = "todo";

/// The most items one list holds.
// PIN(2026-12-13): design value (design §7.11). A plan of more than twenty steps is a plan to split, and
// the list is sent whole in every call: twenty items of the longest text are 2,400 characters [d]. A journal written
// under a bound stays readable only while the bound is not lowered: a call that no longer parses is read as no call
// ([`Standing::on_path`]), so raise this, never lower it.
pub const ITEMS_MAX: usize = 20;

/// The most characters of one item's text, after its white space is trimmed.
// PIN(2026-12-13): design value (design §7.11). One line of a plan, a checkable step; a text over it is
// refused by name so the model says it shorter.
pub const TEXT_MAX: usize = 120;

/// Where an item stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    /// Not started.
    Pending,
    /// Being worked on now: at most one item of a list.
    Doing,
    /// Finished.
    Done,
}

/// One item as the model's call and the journal's `todo` entry write it: `{"text": …, "state": …}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodoItem {
    /// What is to be done.
    pub text: String,
    /// Where it stands.
    pub state: Progress,
}

/// One item of the list as a surface reads it: its text and where it stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    /// What is to be done, trimmed.
    pub text: &'a str,
    /// Where it stands.
    pub state: Progress,
}

/// How many items stand each way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Items not started.
    pub pending: usize,
    /// Items being worked on: at most one.
    pub doing: usize,
    /// Items finished.
    pub done: usize,
}

impl Counts {
    /// All the items.
    #[must_use]
    pub const fn all(self) -> usize {
        self.pending + self.doing + self.done
    }

    /// The items that are not done.
    #[must_use]
    pub const fn left(self) -> usize {
        self.pending + self.doing
    }
}

/// An item's number as `/todo` shows it: counted from 1, in the list's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Number(NonZeroUsize);

impl Number {
    /// The number `n`, `None` for 0.
    #[must_use]
    pub fn new(n: usize) -> Option<Self> {
        NonZeroUsize::new(n).map(Self)
    }

    /// The number, from 1.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }
}

/// A change the person made to the list (`/todo add TEXT`, `/todo done N`, `/todo drop N`, `/todo clear`), as the
/// journal's `todo` entry records it: `{"add": "text"}`, `{"done": 2}`, `{"drop": 2}` or `"clear"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoEdit {
    /// An item added at the end, pending.
    Add(String),
    /// Item N marked done.
    Done(Number),
    /// Item N taken out.
    Drop(Number),
    /// Every item taken out.
    Clear,
}

/// Every way a list is refused, by name (R3). `Display` is for a person, `<name>: <what> — <next step>`, and
/// [`TodoError::for_model`] is the sentence the model reads. Item numbers count from 1.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TodoError {
    /// More than [`ITEMS_MAX`] items.
    #[error(
        "todo_too_many_items: the list would hold {count} items and a list holds at most {ITEMS_MAX} — drop or merge items first"
    )]
    TooMany {
        /// How many it would hold.
        count: usize,
    },
    /// An item's text is empty, or only white space.
    #[error("todo_text_empty: item {item} has no text — write what is to be done")]
    TextEmpty {
        /// The item.
        item: usize,
    },
    /// An item's text is over [`TEXT_MAX`] characters.
    #[error(
        "todo_text_too_long: item {item} is {chars} characters and an item holds at most {TEXT_MAX} — say it shorter"
    )]
    TextTooLong {
        /// The item.
        item: usize,
        /// Its characters, after its white space was trimmed.
        chars: usize,
    },
    /// An item's text holds a line break or another control character.
    #[error(
        "todo_text_not_one_line: item {item} holds a line break or a control character — write each item as one plain line"
    )]
    TextNotOneLine {
        /// The item.
        item: usize,
    },
    /// Two items are `doing`.
    #[error(
        "todo_two_doing: items {first} and {second} are both doing — mark one item doing and the others pending or done"
    )]
    TwoDoing {
        /// The first item marked `doing`.
        first: usize,
        /// The second.
        second: usize,
    },
    /// A person's edit names an item the list does not have.
    #[error(
        "todo_no_such_item: the list has no item {item} (it has {count}) — /todo shows the numbers"
    )]
    NoSuchItem {
        /// The number named.
        item: usize,
        /// How many items there are.
        count: usize,
    },
}

impl TodoError {
    /// The stable name of the refusal, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::TooMany { .. } => "todo_too_many_items",
            Self::TextEmpty { .. } => "todo_text_empty",
            Self::TextTooLong { .. } => "todo_text_too_long",
            Self::TextNotOneLine { .. } => "todo_text_not_one_line",
            Self::TwoDoing { .. } => "todo_two_doing",
            Self::NoSuchItem { .. } => "todo_no_such_item",
        }
    }

    /// The text the model reads: what is wrong, the limit, and what to send instead. The list was not changed.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::TooMany { count } => format!(
                "{name}: the list has {count} items and a list holds at most {ITEMS_MAX}; the list was not changed, send it again with fewer, larger steps."
            ),
            Self::TextEmpty { item } => format!(
                "{name}: item {item} has no text; the list was not changed, send it again with text in every item."
            ),
            Self::TextTooLong { item, chars } => format!(
                "{name}: item {item} is {chars} characters and an item holds at most {TEXT_MAX}; the list was not changed, send it again with that item shorter."
            ),
            Self::TextNotOneLine { item } => format!(
                "{name}: item {item} holds a line break or a control character; the list was not changed, send it again with each item on one plain line."
            ),
            Self::TwoDoing { first, second } => format!(
                "{name}: items {first} and {second} are both doing; the list was not changed, send it again with one item doing."
            ),
            Self::NoSuchItem { item, count } => format!(
                "{name}: the list has no item {item} (it has {count}); the list was not changed."
            ),
        }
    }
}

/// How a call's arguments failed to make a list.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TodoParse {
    /// The arguments are not `{"items": [{"text", "state"}, …]}`.
    #[error(
        "todo_bad_arguments: the arguments are not a list of items ({detail}) — send the call again with arguments that match the schema"
    )]
    Shape {
        /// What the parser said.
        detail: String,
    },
    /// The list is over a bound.
    #[error(transparent)]
    Refused(#[from] TodoError),
}

/// An item's text: one plain line, trimmed, not empty, at most [`TEXT_MAX`] characters.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemText(String);

impl ItemText {
    /// The text of item number `item`, checked.
    fn new(item: usize, text: &str) -> Result<Self, TodoError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(TodoError::TextEmpty { item });
        }
        if text.chars().any(char::is_control) {
            return Err(TodoError::TextNotOneLine { item });
        }
        let chars = text.chars().count();
        if chars > TEXT_MAX {
            return Err(TodoError::TextTooLong { item, chars });
        }
        Ok(Self(text.to_owned()))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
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
    text: ItemText,
    rest: Rest,
}

impl Settled {
    fn row(&self) -> Row<'_> {
        Row {
            text: self.text.as_str(),
            state: match self.rest {
                Rest::Pending => Progress::Pending,
                Rest::Done => Progress::Done,
            },
        }
    }
}

/// The items, in the order they were sent: either none is `doing`, or one is, with the items before and after it.
/// There is no place for a second `doing` item.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    Resting(Vec<Settled>),
    Working {
        before: Vec<Settled>,
        doing: ItemText,
        after: Vec<Settled>,
    },
}

/// What the `items` argument of a call holds.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    items: Vec<TodoItem>,
}

/// The list: its items in order, each pending, doing or done, at most one doing, at most [`ITEMS_MAX`] of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoList(Shape);

impl Default for TodoList {
    /// The list with no item: what a session has before any call, and what an empty call or `/todo clear` leaves.
    fn default() -> Self {
        Self(Shape::Resting(Vec::new()))
    }
}

impl TodoList {
    /// The list a call's arguments hold. An empty list is the list with no item, which is how the model clears it.
    ///
    /// # Errors
    ///
    /// [`TodoParse::Shape`] for arguments that are not the tool's shape; [`TodoParse::Refused`] with the first limit the
    /// list passes ([`TodoList::from_items`]).
    pub fn parse(arguments: &str) -> Result<Self, TodoParse> {
        let args: Args = serde_json::from_str(arguments).map_err(|error| TodoParse::Shape {
            detail: error.to_string(),
        })?;
        Ok(Self::from_items(&args.items)?)
    }

    /// The list of `items`, checked against [`ITEMS_MAX`] and [`TEXT_MAX`] and for one `doing` at most.
    ///
    /// # Errors
    ///
    /// [`TodoError::TooMany`] first, then the first item that breaks a rule, in order.
    pub fn from_items(items: &[TodoItem]) -> Result<Self, TodoError> {
        if items.len() > ITEMS_MAX {
            return Err(TodoError::TooMany { count: items.len() });
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut doing: Option<(usize, ItemText)> = None;
        for (at, raw) in items.iter().enumerate() {
            let item = at + 1;
            let text = ItemText::new(item, &raw.text)?;
            let rest = match raw.state {
                Progress::Pending => Rest::Pending,
                Progress::Done => Rest::Done,
                Progress::Doing => {
                    if let Some((first, _)) = &doing {
                        return Err(TodoError::TwoDoing {
                            first: *first,
                            second: item,
                        });
                    }
                    doing = Some((item, text));
                    continue;
                }
            };
            let settled = Settled { text, rest };
            if doing.is_some() {
                after.push(settled);
            } else {
                before.push(settled);
            }
        }
        Ok(Self(match doing {
            Some((_, doing)) => Shape::Working {
                before,
                doing,
                after,
            },
            None => Shape::Resting(before),
        }))
    }

    /// The items before the `doing` one, the `doing` one, and the items after it; with none `doing`, all the items first.
    fn parts(&self) -> (&[Settled], Option<&ItemText>, &[Settled]) {
        match &self.0 {
            Shape::Resting(items) => (items, None, &[]),
            Shape::Working {
                before,
                doing,
                after,
            } => (before, Some(doing), after),
        }
    }

    /// The items in order.
    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        let (before, doing, after) = self.parts();
        before
            .iter()
            .map(Settled::row)
            .chain(doing.map(|text| Row {
                text: text.as_str(),
                state: Progress::Doing,
            }))
            .chain(after.iter().map(Settled::row))
    }

    /// The items in order, as a call or an entry writes them.
    #[must_use]
    pub fn items(&self) -> Vec<TodoItem> {
        self.rows()
            .map(|row| TodoItem {
                text: row.text.to_owned(),
                state: row.state,
            })
            .collect()
    }

    /// The text of the item being worked on, if one is.
    #[must_use]
    pub fn doing(&self) -> Option<&str> {
        self.parts().1.map(ItemText::as_str)
    }

    /// How many items stand each way.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.rows().fold(Counts::default(), |mut counts, row| {
            match row.state {
                Progress::Pending => counts.pending += 1,
                Progress::Doing => counts.doing += 1,
                Progress::Done => counts.done += 1,
            }
            counts
        })
    }

    /// Whether the list holds no item.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.counts().all() == 0
    }

    /// The line the model reads after a call that set this list: the counts, never the list
    /// (`3 items: 1 done, 1 doing, 1 pending`).
    #[must_use]
    pub fn result_line(&self) -> String {
        let counts = self.counts();
        let noun = if counts.all() == 1 { "item" } else { "items" };
        format!(
            "{} {noun}: {} done, {} doing, {} pending",
            counts.all(),
            counts.done,
            counts.doing,
            counts.pending
        )
    }

    /// The compact block the model is shown: `todo:` and one line an item, `[x]` for done, `[>]` for doing and `[ ]`
    /// for pending. `None` for a list with no item.
    #[must_use]
    pub fn block(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut block = String::from("todo:");
        for row in self.rows() {
            let mark = match row.state {
                Progress::Done => "[x]",
                Progress::Doing => "[>]",
                Progress::Pending => "[ ]",
            };
            block.push('\n');
            block.push_str(mark);
            block.push(' ');
            block.push_str(row.text);
        }
        Some(block)
    }

    /// The list after the person's `edit`.
    ///
    /// # Errors
    ///
    /// [`TodoError::NoSuchItem`] for a number past the list's end; the limits of [`TodoList::from_items`] for an item
    /// added (an empty text, one too long, a twenty-first item).
    pub fn edited(&self, edit: &TodoEdit) -> Result<Self, TodoError> {
        let mut items = self.items();
        let count = items.len();
        let slot = |number: Number| {
            let item = number.get();
            if item > count {
                Err(TodoError::NoSuchItem { item, count })
            } else {
                Ok(item - 1)
            }
        };
        match edit {
            TodoEdit::Add(text) => items.push(TodoItem {
                text: text.clone(),
                state: Progress::Pending,
            }),
            TodoEdit::Done(number) => {
                let at = slot(*number)?;
                if let Some(item) = items.get_mut(at) {
                    item.state = Progress::Done;
                }
            }
            TodoEdit::Drop(number) => {
                let at = slot(*number)?;
                items.remove(at);
            }
            TodoEdit::Clear => items.clear(),
        }
        Self::from_items(&items)
    }
}

/// The answer a call that set `list` gives the model, when the list was `before` it: the counts, or the same counts
/// after `unchanged: ` when the call sent the list as it was. Never the list echoed back.
#[must_use]
pub fn answer(list: &TodoList, before: &TodoList) -> String {
    if list == before {
        format!("unchanged: {}", list.result_line())
    } else {
        list.result_line()
    }
}

/// The person's edits of a session, each under the entry it hangs off (the active head's entry when it was written).
pub struct Edits<'a> {
    tree: &'a Tree,
    by_parent: HashMap<EntryId, Vec<Edit<'a>>>,
}

/// One person's edit: its entry (for its instant) and what it holds.
#[derive(Clone, Copy, Debug)]
pub struct Edit<'a> {
    /// The `todo` entry.
    pub entry: &'a Entry,
    /// The edit and the list after it.
    pub todo: &'a TodoEntry,
}

impl<'a> Edits<'a> {
    /// The `todo` entries of `tree`, in journal order under each parent.
    #[must_use]
    pub fn of(tree: &'a Tree) -> Self {
        let mut by_parent: HashMap<EntryId, Vec<Edit<'a>>> = HashMap::new();
        for entry in tree.resident_entries() {
            if let (EntryBody::Todo(todo), Some(parent)) = (&entry.body, entry.parent) {
                by_parent
                    .entry(parent)
                    .or_default()
                    .push(Edit { entry, todo });
            }
        }
        Self { tree, by_parent }
    }

    /// The edits written while `entry` was the active head's entry, in the order they were written.
    #[must_use]
    pub fn after(&self, entry: EntryId) -> &[Edit<'a>] {
        self.by_parent.get(&entry).map_or(&[], Vec::as_slice)
    }

    /// The edits hanging off `entry` that belong to a path continuing to `next` (`None` when `entry` is the path's
    /// tip). When `next` is `Some(child)`, edits appended after `child` were made later after switching back to
    /// interior `entry` for another branch and are excluded; an unknown `child` excludes all edits rather than
    /// treating the entry as a tip (R4).
    pub fn before(
        &self,
        entry: EntryId,
        next: Option<EntryId>,
    ) -> impl Iterator<Item = Edit<'a>> + '_ {
        #[derive(Clone, Copy)]
        enum Cut {
            Tip,
            Before(usize),
            UnknownChild,
        }
        let cut = match next {
            None => Cut::Tip,
            Some(id) => self
                .tree
                .slot_index(id)
                .map_or(Cut::UnknownChild, Cut::Before),
        };
        self.after(entry)
            .iter()
            .copied()
            .filter(move |edit| match cut {
                Cut::Tip => true,
                Cut::Before(next_slot) => self
                    .tree
                    .slot_index(edit.entry.id)
                    .is_some_and(|edit_slot| edit_slot < next_slot),
                Cut::UnknownChild => false,
            })
    }
}

/// Where the model last saw the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// Nowhere: no list was ever set on the path.
    Never,
    /// In its own call, answered by the `tool` entry at this index of the path.
    Call { at: usize },
    /// In a todo note at this index of the path.
    Note { at: usize },
    /// In the last summary, which restated it.
    Summary,
}

/// Whether tongs has shown the list to the model in a note since the list last changed (the carried and the edited
/// block are each shown once for a change).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Since {
    /// The list changed after the last todo note, or no note was ever written.
    NotShown,
    /// A todo note showed the list as it is.
    Shown,
}

/// The list as the model last saw it, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    list: TodoList,
    at: Shown,
}

/// What the journal says of the list on one path: the list now, what the model last saw of it, and whether a note
/// showed it since it changed. A fold of the path, root first, with the person's edits after the entry each hangs off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    list: TodoList,
    seen: Seen,
    since: Since,
}

impl Default for Standing {
    /// A path with no list.
    fn default() -> Self {
        Self {
            list: TodoList::default(),
            seen: Seen {
                list: TodoList::default(),
                at: Shown::Never,
            },
            since: Since::Shown,
        }
    }
}

/// A todo block due at the tail of a run's first message ([`Standing::due`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// The person changed the list since the model last saw it.
    Edited,
    /// The list was carried from an earlier run with items left, and no note has shown it since it changed.
    Carried,
}

/// Whether a run that the model ends with items left asks it once more (`todo_nudge`): off by default, because what it
/// does to a run has not been measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Nudge {
    /// The run ends when the model ends it.
    #[default]
    Off,
    /// Once a run: the block and [`NUDGE`], and the run goes on.
    Once,
}

/// Whether this run has asked the model once more about the items left ([`Nudge::Once`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Nudged {
    /// Not yet.
    #[default]
    NotNudged,
    /// It has: the run does not ask again.
    Nudged,
}

/// What the note of a run that ends with items left and no call says after the block (the nudge, `todo_nudge: once`).
pub const NUDGE: &str = "items are left: continue, or say why the task stops here";

/// What the carried note says after the block.
pub const CARRIED: &str = "continue it, or send an empty list if this is a different task";

impl Due {
    /// The note that shows `list`.
    #[must_use]
    pub fn note(self, list: &TodoList) -> NoteEntry {
        match (self, list.block()) {
            (Self::Edited, Some(block)) => NoteEntry::of(
                NoteKind::TodoEdited,
                format!("{NOTE_LEAD}the person changed the todo list:\n{block}"),
            ),
            (Self::Edited, None) => NoteEntry::of(
                NoteKind::TodoEdited,
                format!("{NOTE_LEAD}the person cleared the todo list."),
            ),
            (Self::Carried, Some(block)) => NoteEntry::of(
                NoteKind::TodoCarried,
                format!("{NOTE_LEAD}{block}\n{CARRIED}"),
            ),
            // `due` is never `Carried` for an empty list: it has no item left.
            (Self::Carried, None) => NoteEntry::of(
                NoteKind::TodoCarried,
                format!("{NOTE_LEAD}todo: (empty)\n{CARRIED}"),
            ),
        }
    }
}

/// The nudge's note for `list`: the block and [`NUDGE`].
#[must_use]
pub fn nudge_note(list: &TodoList) -> NoteEntry {
    let block = list.block().unwrap_or_else(|| "todo: (empty)".to_owned());
    NoteEntry::of(NoteKind::TodoNudge, format!("{NOTE_LEAD}{block}\n{NUDGE}"))
}

/// The list a model's call set, when `entry` is the `tool` entry that answered one of `calls` with an output and that
/// call was a `todo` call whose arguments make a list. A call refused, rejected, cancelled or never run changed nothing,
/// and stored arguments this build's bounds no longer accept are read as no call (a bound is raised, never lowered).
#[must_use]
pub fn set_by(entry: &Entry, calls: &[crate::engine::Call]) -> Option<TodoList> {
    let EntryBody::Tool(tool) = &entry.body else {
        return None;
    };
    match &tool.result {
        ToolResult::Output { .. } => calls
            .iter()
            .find(|call| call.id == tool.call && call.name.as_str() == TOOL)
            .and_then(|call| TodoList::parse(&call.arguments).ok()),
        ToolResult::Error { .. }
        | ToolResult::Rejected { .. }
        | ToolResult::Cancelled
        | ToolResult::NotRun
        | ToolResult::Interrupted => None,
    }
}

impl Standing {
    /// What the journal says of the list on `path` (root first) of `tree`.
    #[must_use]
    pub fn on_path(tree: &Tree, path: &[Arc<Entry>]) -> Self {
        let edits = Edits::of(tree);
        let mut standing = Self::default();
        let mut calls: &[crate::engine::Call] = &[];
        for (at, entry) in path.iter().enumerate() {
            match &entry.body {
                EntryBody::Assistant(assistant) => calls = &assistant.answer.calls,
                EntryBody::Tool(_) => {
                    if let Some(list) = set_by(entry, calls) {
                        standing.wrote(list, at);
                    }
                }
                EntryBody::Note(note) if note.note.is_todo() => standing.noted(at),
                EntryBody::Header(header) => {
                    if let Why::Compaction(compaction) = &header.why {
                        let tail = path
                            .iter()
                            .position(|entry| entry.id == compaction.tail_start);
                        standing.compacted(&compaction.summary, tail);
                    }
                }
                EntryBody::User(_)
                | EntryBody::Command(_)
                | EntryBody::Cut(_)
                | EntryBody::Note(_)
                | EntryBody::Hook(_)
                | EntryBody::Partial(_)
                | EntryBody::Refused(_)
                | EntryBody::Empty(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Policy(_)
                | EntryBody::Engine(_)
                | EntryBody::Inbox(_)
                | EntryBody::Todo(_)
                | EntryBody::HookEffect(_) => {}
            }
            let next = path.get(at + 1).map(|child| child.id);
            for edit in edits.before(entry.id, next) {
                // A stored list this build's bounds no longer accept is no change (a bound is raised, never lowered).
                if let Ok(list) = TodoList::from_items(&edit.todo.items) {
                    standing.edited(list);
                }
            }
        }
        standing
    }

    /// The list now.
    #[must_use]
    pub const fn list(&self) -> &TodoList {
        &self.list
    }

    /// Whether a todo note showed the list since it last changed.
    #[must_use]
    pub const fn since(&self) -> Since {
        self.since
    }

    /// The model's call set `list`, answered at `at`.
    fn wrote(&mut self, list: TodoList, at: usize) {
        if list != self.list {
            self.since = Since::NotShown;
        }
        self.seen = Seen {
            list: list.clone(),
            at: Shown::Call { at },
        };
        self.list = list;
    }

    /// The person set `list`.
    fn edited(&mut self, list: TodoList) {
        if list != self.list {
            self.since = Since::NotShown;
        }
        self.list = list;
    }

    /// A todo note at `at` showed the list as it is.
    fn noted(&mut self, at: usize) {
        self.seen = Seen {
            list: self.list.clone(),
            at: Shown::Note { at },
        };
        self.since = Since::Shown;
    }

    /// A compaction whose kept tail starts at index `tail` of the path (`None`: not on it) was written here with
    /// `summary`: the summary restated the list when the rule says it would ([`Standing::restates`]) and its text holds
    /// the block (a session whose switch was off when it compacted holds none).
    fn compacted(&mut self, summary: &str, tail: Option<usize>) {
        let restated = self
            .list
            .block()
            .is_some_and(|block| summary.contains(&block));
        if self.restates(tail) && restated {
            self.seen = Seen {
                list: self.list.clone(),
                at: Shown::Summary,
            };
        }
    }

    /// Whether a summary whose kept tail starts at index `tail` restates the list: the list has an item, and nothing the
    /// request after the compaction sends shows it as it is (the model's own call or a note in the kept tail would).
    #[must_use]
    fn restates(&self, tail: Option<usize>) -> bool {
        let in_tail = |at: usize| tail.is_some_and(|tail| at >= tail);
        let visible = self.list == self.seen.list
            && match self.seen.at {
                Shown::Call { at } | Shown::Note { at } => in_tail(at),
                Shown::Summary | Shown::Never => false,
            };
        !self.list.is_empty() && !visible
    }

    /// The todo note due at the tail of a run's first message: the edited block when the person changed the list since
    /// the model last saw it; else the carried block when items are left and no note showed the list since its last
    /// change; else none. Each is due once for a change: the note written makes the next answer `None`.
    #[must_use]
    pub fn due(&self) -> Option<Due> {
        if self.list != self.seen.list {
            return Some(Due::Edited);
        }
        match self.since {
            Since::NotShown if self.list.counts().left() > 0 => Some(Due::Carried),
            Since::NotShown | Since::Shown => None,
        }
    }
}

/// Incremental tracker for [`Standing`] on the active path, updated on every append/edit and rebuilt from flagged
/// slots on branch switch so it remains exact even when pre-compaction entries are shed.
#[derive(Clone, Debug, Default)]
pub(crate) struct TodoTracker {
    /// Current standing on the active path.
    standing: Standing,
    /// Number of path entries on the active path (next appended path entry gets depth `path_len`).
    path_len: usize,
    /// Calls of the most recent `Assistant` entry on the active path while its `tool` entries are being appended.
    last_calls: Vec<crate::engine::Call>,
}

impl TodoTracker {
    /// Builds a tracker for `path_slots` (root-to-tip slot indices) given every `FLAG_TODO_RELEVANT` entry on or
    /// hanging off `path_slots` in journal order.
    pub(crate) fn from_flagged(
        tree: &Tree,
        path_slots: &[usize],
        flagged: &[(usize, Arc<Entry>)],
    ) -> Self {
        let mut slot_to_depth: HashMap<usize, usize> = HashMap::with_capacity(path_slots.len());
        for (depth, &slot_idx) in path_slots.iter().enumerate() {
            slot_to_depth.insert(slot_idx, depth);
        }
        let mut path_entries: HashMap<usize, &Arc<Entry>> = HashMap::new();
        let mut edits_by_parent: HashMap<EntryId, Vec<(usize, &TodoEntry)>> = HashMap::new();
        for (slot_idx, entry) in flagged {
            match &entry.body {
                EntryBody::Todo(todo) => {
                    if let Some(parent) = entry.parent {
                        edits_by_parent
                            .entry(parent)
                            .or_default()
                            .push((*slot_idx, todo));
                    }
                }
                EntryBody::Header(_)
                | EntryBody::User(_)
                | EntryBody::Assistant(_)
                | EntryBody::Tool(_)
                | EntryBody::Command(_)
                | EntryBody::Cut(_)
                | EntryBody::Note(_)
                | EntryBody::Hook(_)
                | EntryBody::Partial(_)
                | EntryBody::Refused(_)
                | EntryBody::Empty(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Policy(_)
                | EntryBody::Engine(_)
                | EntryBody::Inbox(_)
                | EntryBody::HookEffect(_) => {
                    path_entries.insert(*slot_idx, entry);
                }
            }
        }
        let mut tracker = Self::default();
        for (depth, &slot_idx) in path_slots.iter().enumerate() {
            if let Some(&entry) = path_entries.get(&slot_idx) {
                let tail_depth = match &entry.body {
                    EntryBody::Header(header) => match &header.why {
                        Why::Compaction(compaction) => tree
                            .slot_index(compaction.tail_start)
                            .and_then(|tail_slot| slot_to_depth.get(&tail_slot).copied()),
                        Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
                    },
                    EntryBody::User(_)
                    | EntryBody::Assistant(_)
                    | EntryBody::Tool(_)
                    | EntryBody::Command(_)
                    | EntryBody::Cut(_)
                    | EntryBody::Note(_)
                    | EntryBody::Hook(_)
                    | EntryBody::Partial(_)
                    | EntryBody::Refused(_)
                    | EntryBody::Empty(_)
                    | EntryBody::Head(_)
                    | EntryBody::Started(_)
                    | EntryBody::Fact(_)
                    | EntryBody::Policy(_)
                    | EntryBody::Engine(_)
                    | EntryBody::Inbox(_)
                    | EntryBody::Todo(_)
                    | EntryBody::HookEffect(_) => None,
                };
                tracker.apply_path_entry(entry, depth, tail_depth);
            }
            let next_slot = path_slots.get(depth + 1).copied();
            if let Some(entry_id) = tree.slot_id(slot_idx)
                && let Some(edits) = edits_by_parent.get(&entry_id)
            {
                for &(edit_slot, edit) in edits {
                    if next_slot.is_none_or(|limit| edit_slot < limit) {
                        tracker.observe_edit(edit);
                    }
                }
            }
        }
        tracker.path_len = path_slots.len();
        tracker
    }

    /// Builds a tracker from a hydrated `tree`'s active path (called at open/settle before shedding).
    pub(crate) fn from_active(tree: &Tree) -> Self {
        let Some(path_slots) = tree.path_slot_indices(tree.active_entry()) else {
            return Self::default();
        };
        let flagged_slots =
            tree.flagged_slots_for_path(&path_slots, crate::tree::FLAG_TODO_RELEVANT, true);
        let flagged = tree.resolve_slots(&flagged_slots, &[]);
        Self::from_flagged(tree, &path_slots, &flagged)
    }

    /// Advances the tracker by one path entry appended to the active path.
    pub(crate) fn observe_path(&mut self, entry: &Entry, compaction_tail_depth: Option<usize>) {
        let at = self.path_len;
        self.path_len = self.path_len.saturating_add(1);
        self.apply_path_entry(entry, at, compaction_tail_depth);
    }

    /// Applies `entry` at path depth `at`.
    fn apply_path_entry(&mut self, entry: &Entry, at: usize, compaction_tail_depth: Option<usize>) {
        match &entry.body {
            EntryBody::Assistant(assistant) => {
                self.last_calls.clear();
                self.last_calls.extend(
                    assistant
                        .answer
                        .calls
                        .iter()
                        .filter(|call| call.name.as_str() == TOOL)
                        .cloned(),
                );
            }
            EntryBody::Tool(_) => {
                if let Some(list) = set_by(entry, &self.last_calls) {
                    self.standing.wrote(list, at);
                }
            }
            EntryBody::Note(note) if note.note.is_todo() => {
                self.last_calls.clear();
                self.standing.noted(at);
            }
            EntryBody::Header(header) => {
                self.last_calls.clear();
                if let Why::Compaction(compaction) = &header.why {
                    self.standing
                        .compacted(&compaction.summary, compaction_tail_depth);
                }
            }
            EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_) => {
                self.last_calls.clear();
            }
        }
    }

    /// Advances the tracker by a person's `todo` side edit written at the active tip.
    pub(crate) fn observe_edit(&mut self, edit: &TodoEntry) {
        if let Ok(list) = TodoList::from_items(&edit.items) {
            self.standing.edited(list);
        }
    }

    /// Current standing on the active path.
    pub(crate) const fn standing(&self) -> &Standing {
        &self.standing
    }

    /// The block a compaction whose kept tail starts at path depth `tail_depth` should restate, if any.
    pub(crate) fn restated_block(&self, tail_depth: Option<usize>) -> Option<String> {
        self.standing
            .restates(tail_depth)
            .then(|| self.standing.list.block())
            .flatten()
    }
}

/// `text`, the model's summary, with the list restated after it when the request after the compaction would not show
/// the list otherwise (the rule `Standing::restates` names): the one place a summary's text is assembled with the list.
/// `path` is the
/// path the summary was asked for, root first, and `tail_start` the first entry of the tail it keeps.
#[must_use]
pub fn restate_after_summary(
    text: &str,
    tree: &Tree,
    path: &[Arc<Entry>],
    tail_start: EntryId,
) -> String {
    match restated_block(tree, path, tail_start) {
        Some(block) => format!("{}\n\n{block}", text.trim_end()),
        None => text.to_owned(),
    }
}

/// The list's block a summary restates when the kept tail would not show the list otherwise ([`restate_after_summary`]
/// without the summary): what a run's compaction hands to `compaction::marked_restating`.
#[must_use]
pub fn restated_block(tree: &Tree, path: &[Arc<Entry>], tail_start: EntryId) -> Option<String> {
    let standing = Standing::on_path(tree, path);
    let tail = path.iter().position(|entry| entry.id == tail_start);
    standing
        .restates(tail)
        .then(|| standing.list.block())
        .flatten()
}

#[cfg(test)]
mod tests;
