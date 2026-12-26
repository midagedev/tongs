use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::entry::{Entry, EntryBody, NOTE_LEAD, NoteEntry, NoteKind, TodoEntry, ToolResult, Why};
use crate::ids::EntryId;
use crate::tree::Tree;

pub const TOOL: &str = "todo";

// PIN(2026-12-13): design value (design §7.11). A plan of more than twenty steps is a plan to split, and
// the list is sent whole in every call: twenty items of the longest text are 2,400 characters [d]. A journal written
// under a bound stays readable only while the bound is not lowered: a call that no longer parses is read as no call
// ([`Standing::on_path`]), so raise this, never lower it.
pub const ITEMS_MAX: usize = 20;

// PIN(2026-12-13): design value (design §7.11). One line of a plan, a checkable step; a text over it is
// refused by name so the model says it shorter.
pub const TEXT_MAX: usize = 120;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    #[default]
    Pending,
    Doing,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodoItem {
    pub text: String,
    pub state: Progress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    pub text: &'a str,
    pub state: Progress,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub pending: usize,
    pub doing: usize,
    pub done: usize,
}

impl Counts {
    #[must_use]
    pub const fn all(self) -> usize {
        self.pending + self.doing + self.done
    }

    #[must_use]
    pub const fn left(self) -> usize {
        self.pending + self.doing
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Number(NonZeroUsize);

impl Number {
    #[must_use]
    pub fn new(n: usize) -> Option<Self> {
        NonZeroUsize::new(n).map(Self)
    }

    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoEdit {
    Add(String),
    Done(Number),
    Drop(Number),
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LongText {
    pub item: usize,
    pub chars: usize,
}

impl LongText {
    fn of(item: usize, text: &str) -> Option<Self> {
        let chars = text.trim().chars().count();
        (chars > TEXT_MAX).then_some(Self { item, chars })
    }
}

fn lengths(items: &[LongText]) -> String {
    items
        .iter()
        .map(|LongText { item, chars }| format!("item {item} is {chars} characters"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TodoError {
    #[error(
        "todo_too_many_items: the list would hold {count} items and a list holds at most {ITEMS_MAX} — drop or merge items first"
    )]
    TooMany { count: usize },
    #[error("todo_text_empty: item {item} has no text — write what is to be done")]
    TextEmpty { item: usize },
    #[error(
        "todo_text_too_long: {} and an item holds at most {TEXT_MAX} — say it shorter",
        lengths(.items)
    )]
    TextTooLong { items: Vec<LongText> },
    #[error(
        "todo_text_not_one_line: item {item} holds a line break or a control character — write each item as one plain line"
    )]
    TextNotOneLine { item: usize },
    #[error(
        "todo_two_doing: items {first} and {second} are both doing — mark one item doing and the others pending or done"
    )]
    TwoDoing { first: usize, second: usize },
    #[error(
        "todo_no_such_item: the list has no item {item} (it has {count}) — /todo shows the numbers"
    )]
    NoSuchItem { item: usize, count: usize },
}

impl TodoError {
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
            Self::TextTooLong { items } => format!(
                "{name}: {} and an item holds at most {TEXT_MAX}; the list was not changed, send it again with every item well under that.",
                lengths(items)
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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TodoParse {
    #[error(
        "todo_bad_arguments: the arguments are not a list of items ({detail}) — send the call again with arguments that match the schema"
    )]
    Shape { detail: String },
    #[error(transparent)]
    Refused(#[from] TodoError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemText(String);

impl ItemText {
    fn new(item: usize, text: &str) -> Result<Self, TodoError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(TodoError::TextEmpty { item });
        }
        if text.chars().any(char::is_control) {
            return Err(TodoError::TextNotOneLine { item });
        }
        if let Some(long) = LongText::of(item, text) {
            return Err(TodoError::TextTooLong { items: vec![long] });
        }
        Ok(Self(text.to_owned()))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rest {
    Pending,
    Done,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    Resting(Vec<Settled>),
    Working {
        before: Vec<Settled>,
        doing: ItemText,
        after: Vec<Settled>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    items: Vec<SentItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SentItem {
    text: String,
    #[serde(default)]
    state: Progress,
}

impl From<SentItem> for TodoItem {
    fn from(sent: SentItem) -> Self {
        Self {
            text: sent.text,
            state: sent.state,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoList(Shape);

impl Default for TodoList {
    fn default() -> Self {
        Self(Shape::Resting(Vec::new()))
    }
}

impl TodoList {
    pub fn parse(arguments: &str) -> Result<Self, TodoParse> {
        let args: Args = serde_json::from_str(arguments).map_err(|error| TodoParse::Shape {
            detail: error.to_string(),
        })?;
        let items: Vec<TodoItem> = args.items.into_iter().map(TodoItem::from).collect();
        Ok(Self::from_items(&items)?)
    }

    pub fn from_items(items: &[TodoItem]) -> Result<Self, TodoError> {
        if items.len() > ITEMS_MAX {
            return Err(TodoError::TooMany { count: items.len() });
        }
        let long: Vec<LongText> = items
            .iter()
            .enumerate()
            .filter_map(|(at, raw)| LongText::of(at + 1, &raw.text))
            .collect();
        if !long.is_empty() {
            return Err(TodoError::TextTooLong { items: long });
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

    #[must_use]
    pub fn items(&self) -> Vec<TodoItem> {
        self.rows()
            .map(|row| TodoItem {
                text: row.text.to_owned(),
                state: row.state,
            })
            .collect()
    }

    #[must_use]
    pub fn doing(&self) -> Option<&str> {
        self.parts().1.map(ItemText::as_str)
    }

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

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.counts().all() == 0
    }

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

#[must_use]
pub fn answer(list: &TodoList, before: &TodoList) -> String {
    if list == before {
        format!("unchanged: {}", list.result_line())
    } else {
        list.result_line()
    }
}

pub struct Edits<'a> {
    tree: &'a Tree,
    by_parent: HashMap<EntryId, Vec<Edit<'a>>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Edit<'a> {
    pub entry: &'a Entry,
    pub todo: &'a TodoEntry,
}

impl<'a> Edits<'a> {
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

    #[must_use]
    pub fn after(&self, entry: EntryId) -> &[Edit<'a>] {
        self.by_parent.get(&entry).map_or(&[], Vec::as_slice)
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Never,
    Call { at: usize },
    Note { at: usize },
    Summary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Since {
    NotShown,
    Shown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    list: TodoList,
    at: Shown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    list: TodoList,
    seen: Seen,
    since: Since,
}

impl Default for Standing {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Edited,
    Carried,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Nudge {
    #[default]
    Off,
    Once,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Nudged {
    #[default]
    NotNudged,
    Nudged,
}

pub const NUDGE: &str = "items are left: continue, or say why the task stops here";

pub const CARRIED: &str = "continue it, or send an empty list if this is a different task";

impl Due {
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
            (Self::Carried, None) => NoteEntry::of(
                NoteKind::TodoCarried,
                format!("{NOTE_LEAD}todo: (empty)\n{CARRIED}"),
            ),
        }
    }
}

#[must_use]
pub fn nudge_note(list: &TodoList) -> NoteEntry {
    let block = list.block().unwrap_or_else(|| "todo: (empty)".to_owned());
    NoteEntry::of(NoteKind::TodoNudge, format!("{NOTE_LEAD}{block}\n{NUDGE}"))
}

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
                if let Ok(list) = TodoList::from_items(&edit.todo.items) {
                    standing.edited(list);
                }
            }
        }
        standing
    }

    #[must_use]
    pub const fn list(&self) -> &TodoList {
        &self.list
    }

    #[must_use]
    pub const fn since(&self) -> Since {
        self.since
    }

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

    fn edited(&mut self, list: TodoList) {
        if list != self.list {
            self.since = Since::NotShown;
        }
        self.list = list;
    }

    fn noted(&mut self, at: usize) {
        self.seen = Seen {
            list: self.list.clone(),
            at: Shown::Note { at },
        };
        self.since = Since::Shown;
    }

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

#[derive(Clone, Debug, Default)]
pub(crate) struct TodoTracker {
    standing: Standing,
    path_len: usize,
    last_calls: Vec<crate::engine::Call>,
}

impl TodoTracker {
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

    pub(crate) fn from_active(tree: &Tree) -> Self {
        let Some(path_slots) = tree.path_slot_indices(tree.active_entry()) else {
            return Self::default();
        };
        let flagged_slots =
            tree.flagged_slots_for_path(&path_slots, crate::tree::FLAG_TODO_RELEVANT, true);
        let flagged = tree.resolve_slots(&flagged_slots, &[]);
        Self::from_flagged(tree, &path_slots, &flagged)
    }

    pub(crate) fn observe_path(&mut self, entry: &Entry, compaction_tail_depth: Option<usize>) {
        let at = self.path_len;
        self.path_len = self.path_len.saturating_add(1);
        self.apply_path_entry(entry, at, compaction_tail_depth);
    }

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

    pub(crate) fn observe_edit(&mut self, edit: &TodoEntry) {
        if let Ok(list) = TodoList::from_items(&edit.items) {
            self.standing.edited(list);
        }
    }

    pub(crate) const fn standing(&self) -> &Standing {
        &self.standing
    }

    pub(crate) fn restated_block(&self, tail_depth: Option<usize>) -> Option<String> {
        self.standing
            .restates(tail_depth)
            .then(|| self.standing.list.block())
            .flatten()
    }
}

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
