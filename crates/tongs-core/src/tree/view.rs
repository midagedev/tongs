//! The tree as a host reads it at rest (design §11.4): each node with its place, turn, label and token count, the
//! heads, and the facts a resume card shows ([`SessionCard`]).
//!
//! A view is built in one pass over the entries in journal order. A parent is written before its children, so each
//! node's values come from its parent's, already made: no path is walked per node, and a view is O(entries).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::Tree;
use crate::compaction;
use crate::engine::{CallId, EngineId};
use crate::entry::{Class, Entry, EntryBody, Folder, HeadName, Kind, Origin, ToolResult, Why};
use crate::ids::{EntryId, SessionId};
use crate::journal::JournalError;
use crate::outcome::{Reused, Verdict};
use crate::store::Holding;
use crate::units::{Bytes, Tokens, UnixMillis};

/// PIN(2026-12-09): 120 characters — design value: a label is one line of an overlay or a list; a terminal of 80 to 200
/// columns shows it whole or cuts it further.
const LABEL: usize = 120;

/// One node of the tree: a path entry, where it sits and what a person reads of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The entry.
    pub id: EntryId,
    /// Its parent; `None` for the root `header`.
    pub parent: Option<EntryId>,
    /// `header`, `user`, `assistant` or `tool`.
    pub kind: Kind,
    /// When it was written.
    pub at: UnixMillis,
    /// The turn it belongs to on its path, counted from 1: a `user` entry a person or the host wrote (not a note)
    /// that does not continue a user run opens the next turn. The root is turn 0.
    pub turn: u32,
    /// One line for a person: a user's or an answer's first line, the tools an answer calls, a tool's result, a
    /// header's reason; at most 120 characters.
    pub label: String,
    /// The tokens of the path through this entry as the engine counted them, where a count came: for an answer, its
    /// request's prompt plus its completion (derived from the two reported counts); for an entry a request was sent
    /// from, that request's prompt (the last such request). `None` when no count covers it.
    pub tokens: Option<Tokens>,
    /// An answer's verdict, as journaled.
    pub verdict: Option<Verdict>,
    /// The calls on its path that have no result at this entry: more than zero for an answer with calls and for a
    /// `tool` entry before its turn's last.
    pub waiting: u32,
    /// The path entries hanging off it.
    pub children: u32,
    /// The heads that name it, by name.
    pub heads: Vec<HeadName>,
}

impl Node {
    /// Whether a branch may start here (design §6.1): no call on its path waits for a result.
    #[must_use]
    pub const fn is_branch_point(&self) -> bool {
        self.waiting == 0
    }
}

/// A head and where it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadView {
    /// The head's name.
    pub name: HeadName,
    /// The entry it names.
    pub entry: EntryId,
    /// Whether it is the active head, where the next turn appends.
    pub active: bool,
    /// The turn its entry belongs to.
    pub turn: u32,
}

/// What a session list and a resume card show of a session, read without its lock (design §11.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCard {
    /// The session.
    pub session: SessionId,
    /// The first line of the first typed user entry, in journal order; empty for a session nobody prompted yet.
    pub title: String,
    /// The work folder the session was started in, as its first header records it; [`Folder::Unrecorded`] for a
    /// journal written before the header held one.
    pub folder: Folder,
    /// When its last whole entry was written.
    pub last_activity: UnixMillis,
    /// Its whole entries.
    pub entries: u32,
    /// How many heads it has.
    pub heads: u32,
    /// The active head.
    pub active: HeadName,
    /// The turns on the active head's path.
    pub turns: u32,
    /// The verdict of its last answer, in journal order.
    pub last_verdict: Option<Verdict>,
    /// The engine of its last request, in journal order.
    pub last_engine: Option<EngineId>,
    /// Whether a call with an effect was marked `started` and has no `tool` entry. Every such call is in this state
    /// while it runs (the mark is written ahead of the call), and a run that died leaves one so until a repair calls it
    /// `interrupted` at the next open (design §6.2). The card is read without the session's lock, so it cannot say which:
    /// [`Calls::of`] says it from the lock.
    pub unanswered: bool,
    /// The bytes after the journal's last whole line, left out of the view: a write in flight in another client, or a
    /// torn line the next open cuts.
    pub pending: Bytes,
}

/// What a session's calls with an effect are, as a reader that takes no lock can say: the journal's marks set against
/// whether a client holds the session's lock when asked ([`DirStore::holding`](crate::store::DirStore::holding)).
///
/// A card alone does not word its unanswered call, so [`Calls::of`] takes the lock's answer with it and has no form
/// without:
///
/// ```
/// use tongs_core::store::Holding;
/// use tongs_core::tree::{Calls, SessionCard};
///
/// fn worded(card: &SessionCard, lock: Holding) -> Calls {
///     Calls::of(card, lock)
/// }
/// ```
///
/// ```compile_fail,E0061
/// use tongs_core::tree::{Calls, SessionCard};
///
/// fn worded(card: &SessionCard) -> Calls {
///     Calls::of(card)
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Calls {
    /// Every call marked `started` has its `tool` entry.
    Settled,
    /// A call marked `started` has no `tool` entry and no client holds the lock: the run that made it is over, and what
    /// the call did is not known until a repair calls it `interrupted` at the next open.
    Left,
    /// A call marked `started` has no `tool` entry and a client holds the lock: the call is running, as every effectful
    /// call is between its mark and its result.
    InFlight,
    /// A call marked `started` has no `tool` entry and the lock could not be asked: neither is said.
    Unknown,
}

impl Calls {
    /// What `card`'s journal says of its calls, read against `lock`. The lock is asked before the journal is read, so
    /// that a run that ends between the two is read as running (its call settles in the next read), and never as
    /// over before it was.
    #[must_use]
    pub const fn of(card: &SessionCard, lock: Holding) -> Self {
        match (card.unanswered, lock) {
            (false, Holding::Free | Holding::Held | Holding::Unreadable) => Self::Settled,
            (true, Holding::Free) => Self::Left,
            (true, Holding::Held) => Self::InFlight,
            (true, Holding::Unreadable) => Self::Unknown,
        }
    }
}

/// One session of a store's listing: its card, or why its journal could not be read.
#[derive(Debug)]
pub struct Listed {
    /// The session.
    pub session: SessionId,
    /// Its card, or the error reading it gave; one damaged journal does not hide the others.
    pub card: Result<SessionCard, JournalError>,
}

/// A session's tree as read at one moment, with each node's values (design §6.1 `view_session`, `Session::tree`).
#[derive(Clone, Debug)]
pub struct TreeView {
    /// The tree read.
    tree: Tree,
    /// The path entries, in journal order: a parent before its children.
    nodes: Vec<Node>,
    /// Each node's place in `nodes` (lookups only, never iterated: R23).
    index: HashMap<EntryId, usize>,
    /// The heads, by name.
    heads: Vec<HeadView>,
    /// The resume card's facts.
    card: SessionCard,
}

/// What one pass over the entries keeps besides the nodes.
#[derive(Default)]
struct Pass {
    /// Each `tool` entry's answer: the assistant entry whose call it answers.
    owners: HashMap<EntryId, EntryId>,
    /// The calls answered, as (assistant entry, call).
    answered: HashSet<(EntryId, CallId)>,
    /// The calls marked `started`, in journal order.
    started: Vec<(EntryId, CallId)>,
    /// The first typed user line.
    title: Option<String>,
    /// The folder the root header records.
    folder: Folder,
    /// The last answer's verdict.
    verdict: Option<Verdict>,
    /// The last request's engine.
    engine: Option<EngineId>,
}

impl TreeView {
    /// The view of `tree`, session `session`'s, with `pending` bytes after its last whole line left out.
    #[must_use]
    pub fn new(session: SessionId, tree: Tree, pending: Bytes) -> Self {
        let mut nodes: Vec<Node> = Vec::with_capacity(tree.entries().len());
        let mut index: HashMap<EntryId, usize> = HashMap::with_capacity(tree.entries().len());
        for entry in tree.entries() {
            if entry.kind().class() != Class::Path {
                continue;
            }
            let parent = entry.parent.and_then(|id| index.get(&id).copied());
            let mut node = node(entry, parent.and_then(|at| nodes.get(at)));
            if let Some(label) = compaction_label(&tree, entry) {
                node.label = label;
            }
            if let Some(parent) = parent.and_then(|at| nodes.get_mut(at)) {
                parent.children = parent.children.saturating_add(1);
                counted_from(parent, entry);
            }
            index.insert(entry.id, nodes.len());
            nodes.push(node);
        }
        let mut heads = Vec::new();
        for (name, id) in tree.heads() {
            let at = index.get(&id).copied();
            if let Some(node) = at.and_then(|at| nodes.get_mut(at)) {
                node.heads.push(name.clone());
            }
            heads.push(HeadView {
                name: name.clone(),
                entry: id,
                active: name == tree.active(),
                turn: at.and_then(|at| nodes.get(at)).map_or(0, |node| node.turn),
            });
        }
        let card = SessionCard::read(session, &tree, pending);
        Self {
            tree,
            nodes,
            index,
            heads,
            card,
        }
    }

    /// The session.
    #[must_use]
    pub fn session(&self) -> SessionId {
        self.card.session
    }

    /// The tree read: every entry, side and off-path ones included, for pricing ([`crate::run::price`]) and paths.
    #[must_use]
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The nodes (path entries) in journal order: a parent comes before its children.
    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The node of entry `id`, when it is a path entry of the tree.
    #[must_use]
    pub fn node(&self, id: EntryId) -> Option<&Node> {
        self.index.get(&id).and_then(|&at| self.nodes.get(at))
    }

    /// The heads, by name.
    #[must_use]
    pub fn heads(&self) -> &[HeadView] {
        &self.heads
    }

    /// The active head's name.
    #[must_use]
    pub fn active(&self) -> &HeadName {
        self.tree.active()
    }

    /// The entries on head `name`'s path, root first; `None` when the tree has no such head.
    #[must_use]
    pub fn head_path(&self, name: &HeadName) -> Option<Vec<EntryId>> {
        self.tree
            .head_path(name)
            .map(|path| path.iter().map(|entry| entry.id).collect())
    }

    /// The resume card's facts.
    #[must_use]
    pub fn card(&self) -> &SessionCard {
        &self.card
    }
}

impl SessionCard {
    /// The card of `tree`, session `session`'s, with `pending` bytes after its last whole line left out: one pass over
    /// the entries and one walk of the active path.
    #[must_use]
    pub fn read(session: SessionId, tree: &Tree, pending: Bytes) -> Self {
        let mut pass = Pass::default();
        for entry in tree.entries() {
            pass.note(entry);
        }
        let mut turns: u32 = 0;
        let mut before: Option<Kind> = None;
        for entry in tree.path() {
            if let EntryBody::User(user) = &entry.body {
                turns = turns.saturating_add(u32::from(opens_turn(user.origin, before)));
            }
            before = Some(entry.kind());
        }
        Self {
            session,
            title: pass.title.unwrap_or_default(),
            folder: pass.folder,
            last_activity: tree
                .entries()
                .last()
                .map_or(UnixMillis::new(0), |entry| entry.at),
            entries: count(tree.entries().len()),
            heads: count(tree.heads().count()),
            active: tree.active().clone(),
            turns,
            last_verdict: pass.verdict,
            last_engine: pass.engine,
            unanswered: pass
                .started
                .iter()
                .any(|mark| !pass.answered.contains(mark)),
            pending,
        }
    }
}

impl Pass {
    /// Notes what the card reads of `entry`, path entry or not.
    fn note(&mut self, entry: &Arc<Entry>) {
        match &entry.body {
            EntryBody::User(user) if user.origin == Origin::Typed && self.title.is_none() => {
                self.title = Some(title_of(&user.text));
            }
            EntryBody::Assistant(assistant) => {
                self.verdict = Some(assistant.verdict.clone());
                self.engine = Some(assistant.request.engine.clone());
            }
            EntryBody::Partial(partial) => self.engine = Some(partial.request.engine.clone()),
            EntryBody::Refused(refused) => self.engine = Some(refused.request.engine.clone()),
            EntryBody::Empty(empty) => self.engine = Some(empty.request.engine.clone()),
            EntryBody::Tool(tool) => {
                let owner = entry
                    .parent
                    .and_then(|parent| self.owners.get(&parent).copied().or(Some(parent)));
                if let Some(owner) = owner {
                    self.owners.insert(entry.id, owner);
                    self.answered.insert((owner, tool.call.clone()));
                }
            }
            EntryBody::Started(mark) => self.started.push((mark.entry, mark.call.clone())),
            // Only the root header records the folder; a later one holds none (the journal does not read otherwise).
            EntryBody::Header(header) if entry.parent.is_none() => {
                self.folder = header.folder.clone();
            }
            EntryBody::Header(_)
            | EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Cut(_)
            | EntryBody::Head(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::Policy(_) => {}
        }
    }
}

/// The node of path entry `entry`, whose parent's node is `parent`.
fn node(entry: &Arc<Entry>, parent: Option<&Node>) -> Node {
    let before = parent.map_or(0, |node| node.turn);
    let (turn, waiting, tokens, verdict) = match &entry.body {
        EntryBody::User(user) => {
            let opens = opens_turn(user.origin, parent.map(|node| node.kind));
            (before.saturating_add(u32::from(opens)), 0, None, None)
        }
        EntryBody::Assistant(assistant) => {
            let tokens = match (assistant.usage.reused, assistant.usage.completion) {
                (Reused::Reported { prompt, .. }, Some(completion)) => {
                    prompt.checked_add(completion)
                }
                (Reused::Reported { .. } | Reused::NotReported, _) => None,
            };
            (
                before,
                count(assistant.answer.calls.len()),
                tokens,
                Some(assistant.verdict.clone()),
            )
        }
        EntryBody::Tool(_) => (
            before,
            parent.map_or(0, |node| node.waiting.saturating_sub(1)),
            None,
            None,
        ),
        // A person's command is a user-side note: it opens no turn, as a context note does not. A cut answer is an answer
        // the person stopped: it opens none either, and holds no count (the `partial` it repeats reported none).
        EntryBody::Header(_)
        | EntryBody::Command(_)
        | EntryBody::Note(_)
        | EntryBody::Cut(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::Policy(_) => (before, 0, None, None),
    };
    Node {
        id: entry.id,
        parent: entry.parent,
        kind: entry.kind(),
        at: entry.at,
        turn,
        label: label(entry),
        tokens,
        verdict,
        waiting,
        children: 0,
        heads: Vec::new(),
    }
}

/// The label of a compaction header: `compaction · 9 turns`, from the turns it summarized (read from the path, as a replay
/// reads them). `None` for any other entry, or a header whose path does not hold the turns it names.
fn compaction_label(tree: &Tree, entry: &Entry) -> Option<String> {
    let EntryBody::Header(header) = &entry.body else {
        return None;
    };
    let Why::Compaction(_) = &header.why else {
        return None;
    };
    let path = tree.path_to(entry.id)?;
    let covered = compaction::covered(&path, path.len().checked_sub(1)?)?;
    let unit = if covered.turns == 1 { "turn" } else { "turns" };
    Some(format!("compaction · {} {unit}", covered.turns))
}

/// Whether a `user` entry of `origin`, after an entry of kind `before` (`None` at the root), opens a turn: one a
/// person or the host wrote, not a note, that does not continue a user run.
pub(crate) fn opens_turn(origin: Origin, before: Option<Kind>) -> bool {
    origin != Origin::Note && before != Some(Kind::User)
}

/// Gives `parent` the prompt count of the request `child` answers, when `child` is an answer that reported one: the
/// tokens of the path through `parent`, as that request counted them.
fn counted_from(parent: &mut Node, child: &Entry) {
    if let EntryBody::Assistant(answer) = &child.body
        && let Reused::Reported { prompt, .. } = answer.usage.reused
    {
        parent.tokens = Some(prompt);
    }
}

/// One line for a person of path entry `entry`.
fn label(entry: &Entry) -> String {
    match &entry.body {
        EntryBody::Header(header) => match &header.why {
            Why::Start => "start".to_owned(),
            // Tongs' own words, never the summary's text: the model wrote it, and it starts with the same mark whatever it
            // says. [`compaction_label`] adds the turns it covers where the path is known.
            Why::Compaction(_) => "compaction".to_owned(),
            Why::Tools => "tools changed".to_owned(),
            Why::System => "system text changed".to_owned(),
            Why::Settings => "settings changed".to_owned(),
            Why::Wire => "wire profile changed".to_owned(),
        },
        EntryBody::User(user) => cap(first_line(&user.text)),
        EntryBody::Assistant(assistant) => {
            let answer = &assistant.answer;
            if !first_line(&answer.text).is_empty() {
                cap(first_line(&answer.text))
            } else if !answer.calls.is_empty() {
                let names: Vec<&str> = answer.calls.iter().map(|call| call.name.as_str()).collect();
                cap(&format!("calls {}", names.join(", ")))
            } else {
                cap(first_line(&answer.reasoning))
            }
        }
        EntryBody::Tool(tool) => match &tool.result {
            ToolResult::Output { text, .. } => cap(first_line(text)),
            ToolResult::Error { name, .. } => name.as_str().to_owned(),
            ToolResult::Rejected { .. } => "rejected".to_owned(),
            ToolResult::Cancelled => "cancelled".to_owned(),
            ToolResult::NotRun => "not_run".to_owned(),
            ToolResult::Interrupted => "interrupted".to_owned(),
        },
        EntryBody::Command(command) => cap(&format!("ran {}", first_line(&command.command))),
        EntryBody::Cut(cut) => cap(first_line(&cut.answer.text)),
        // Tongs' own word for the note, not its text: the person reads what it is, not the paragraph the model reads.
        EntryBody::Note(note) => cap(&format!("note: {}", note.note)),
        EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::Policy(_) => String::new(),
    }
}

/// The title a session takes from its first typed prompt `text`: its first line that holds more than white space, cut to
/// [`LABEL`] characters. The one rule: the session list, the status line and the terminal's title all read it.
#[must_use]
pub fn title_of(text: &str) -> String {
    cap(first_line(text))
}

/// The first line of `text` that holds more than white space, trimmed.
fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// `text` cut to [`LABEL`] characters, a cut one ending in `…`.
fn cap(text: &str) -> String {
    match text.char_indices().nth(LABEL) {
        None => text.to_owned(),
        Some((end, _)) => {
            let mut out = text.get(..end).unwrap_or_default().to_owned();
            out.pop();
            out.push('…');
            out
        }
    }
}

/// A count of things held in memory, as a `u32`; saturating, which a journal never reaches.
fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_the_first_written_line_cut_to_its_cap() {
        assert_eq!(
            first_line("\n  \n  hello there \nnext"),
            "hello there",
            "blank lines are skipped and the line trimmed"
        );
        assert_eq!(cap("short"), "short", "a short line is whole");
        let long = "é".repeat(LABEL + 5);
        let capped = cap(&long);
        assert_eq!(
            capped.chars().count(),
            LABEL,
            "a long line is cut to the cap, ellipsis included"
        );
        assert!(capped.ends_with('…'), "a cut line says it was cut");
    }
}
