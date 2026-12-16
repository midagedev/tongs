use std::collections::HashMap;
use std::sync::Arc;

use super::{EntryLocation, EntryRef, Tree, TreeError};
use crate::compaction;
use crate::engine::EngineId;
use crate::entry::{Class, Entry, EntryBody, Folder, HeadName, Kind, Origin, ToolResult, Why};
use crate::ids::{EntryId, SessionId};
use crate::journal::JournalError;
use crate::outcome::{Reused, Verdict};
use crate::store::Holding;
use crate::units::{Bytes, Tokens, UnixMillis};

// PIN(2026-12-09): 120 characters — design value: a label is one line of an overlay or a list; a terminal of 80 to 200
// columns shows it whole or cuts it further.
const LABEL: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: EntryId,
    pub parent: Option<EntryId>,
    pub kind: Kind,
    pub at: UnixMillis,
    pub turn: u32,
    pub label: String,
    pub tokens: Option<Tokens>,
    pub verdict: Option<Verdict>,
    pub waiting: u32,
    pub children: u32,
    pub heads: Vec<HeadName>,
}

impl Node {
    #[must_use]
    pub const fn is_branch_point(&self) -> bool {
        self.waiting == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadView {
    pub name: HeadName,
    pub entry: EntryId,
    pub active: bool,
    pub turn: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCard {
    pub session: SessionId,
    pub title: String,
    pub folder: Folder,
    pub last_activity: UnixMillis,
    pub entries: u32,
    pub heads: u32,
    pub active: HeadName,
    pub turns: u32,
    pub last_verdict: Option<Verdict>,
    pub last_engine: Option<EngineId>,
    pub unanswered: bool,
    pub pending: Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Calls {
    Settled,
    Left,
    InFlight,
    Unknown,
}

impl Calls {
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

#[derive(Debug)]
pub struct Listed {
    pub session: SessionId,
    pub card: Result<SessionCard, JournalError>,
}

#[derive(Clone, Debug)]
pub struct TreeView {
    tree: Tree,
    nodes: Vec<Node>,
    index: HashMap<EntryId, usize>,
    heads: Vec<HeadView>,
    card: SessionCard,
}

impl TreeView {
    pub fn new(session: SessionId, tree: Tree, pending: Bytes) -> Result<Self, TreeError> {
        let mut nodes: Vec<Node> = Vec::with_capacity(tree.len());
        let mut index: HashMap<EntryId, usize> = HashMap::with_capacity(tree.len());
        for slot in tree.slots() {
            let entry = match slot {
                EntryRef::Resident(entry) => entry,
                EntryRef::Shed(meta) => {
                    return Err(TreeError::EntryShed {
                        entry: meta.id,
                        line: meta.location.map_or(0, EntryLocation::line),
                    });
                }
            };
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
        Ok(Self {
            tree,
            nodes,
            index,
            heads,
            card,
        })
    }

    #[must_use]
    pub fn session(&self) -> SessionId {
        self.card.session
    }

    #[must_use]
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    #[must_use]
    pub fn node(&self, id: EntryId) -> Option<&Node> {
        self.index.get(&id).and_then(|&at| self.nodes.get(at))
    }

    #[must_use]
    pub fn heads(&self) -> &[HeadView] {
        &self.heads
    }

    #[must_use]
    pub fn active(&self) -> &HeadName {
        self.tree.active()
    }

    #[must_use]
    pub fn head_path(&self, name: &HeadName) -> Option<Vec<EntryId>> {
        self.tree.path_ids(self.tree.head(name)?)
    }

    #[must_use]
    pub fn card(&self) -> &SessionCard {
        &self.card
    }
}

impl SessionCard {
    #[must_use]
    pub fn read(session: SessionId, tree: &Tree, pending: Bytes) -> Self {
        Self {
            session,
            title: tree.title().to_owned(),
            folder: tree.folder().clone(),
            last_activity: tree.last_activity(),
            entries: count(tree.len()),
            heads: count(tree.heads().count()),
            active: tree.active().clone(),
            turns: tree.active_turns(),
            last_verdict: tree.last_verdict().cloned(),
            last_engine: tree.last_request_engine().cloned(),
            unanswered: tree.has_unanswered_started(),
            pending,
        }
    }
}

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
        EntryBody::Header(_)
        | EntryBody::Command(_)
        | EntryBody::Note(_)
        | EntryBody::Hook(_)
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
        | EntryBody::HookEffect(_)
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

pub(crate) fn opens_turn(origin: Origin, before: Option<Kind>) -> bool {
    origin != Origin::Note && before != Some(Kind::User)
}

fn counted_from(parent: &mut Node, child: &Entry) {
    if let EntryBody::Assistant(answer) = &child.body
        && let Reused::Reported { prompt, .. } = answer.usage.reused
    {
        parent.tokens = Some(prompt);
    }
}

fn label(entry: &Entry) -> String {
    match &entry.body {
        EntryBody::Header(header) => match &header.why {
            Why::Start => "start".to_owned(),
            Why::Compaction(_) => "compaction".to_owned(),
            Why::Tools => "tools changed".to_owned(),
            Why::System => "system text changed".to_owned(),
            Why::Settings => "settings changed".to_owned(),
            Why::Wire => "wire profile changed".to_owned(),
        },
        EntryBody::User(user) => title_of(&user.text),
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
        EntryBody::Note(note) => cap(&format!("note: {}", note.note)),
        EntryBody::Hook(hook) => cap(&format!("hook {}: {}", hook.event.name(), hook.hook)),
        EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_)
        | EntryBody::Policy(_) => String::new(),
    }
}

// WHY: a skill command goes to the model as a sentence (`Use the skill rex.`); the person typed `/rex`, and that is what a
// title and a label say.
#[must_use]
pub fn title_of(text: &str) -> String {
    match crate::skills::typed_form(text) {
        Some(typed) => cap(first_line(&typed)),
        None => cap(first_line(text)),
    }
}

pub(crate) fn cap_first_line(text: &str) -> String {
    title_of(text)
}

fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

fn trim_trailing_cut(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ';' | ','))
}

fn cap(text: &str) -> String {
    if text.char_indices().nth(LABEL).is_none() {
        return text.to_owned();
    }
    let Some((keep_end, next)) = text.char_indices().nth(LABEL.saturating_sub(1)) else {
        return "…".to_owned();
    };
    let prefix = text.get(..keep_end).unwrap_or("");
    let head = if next.is_whitespace() || matches!(next, '/' | '\\') {
        let trimmed = trim_trailing_cut(prefix);
        if trimmed.is_empty() {
            prefix.trim_end()
        } else {
            trimmed
        }
    } else {
        let mut found = None;
        for (idx, ch) in prefix.char_indices().rev() {
            if ch.is_whitespace() {
                let candidate = trim_trailing_cut(prefix.get(..idx).unwrap_or(""));
                if !candidate.is_empty() {
                    found = Some(candidate);
                    break;
                }
            } else if matches!(ch, '/' | '\\') {
                let before = prefix.get(..idx).unwrap_or("");
                let token_before = before.rsplit(char::is_whitespace).next().unwrap_or("");
                if token_before.chars().any(|c| !matches!(c, '/' | '\\')) {
                    found = Some(prefix.get(..idx + ch.len_utf8()).unwrap_or(prefix));
                    break;
                }
            }
        }
        found.unwrap_or_else(|| prefix.trim_end())
    };
    let mut out = String::with_capacity(head.len() + '…'.len_utf8());
    out.push_str(head);
    out.push('…');
    out
}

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
        let words = "alpha ".repeat(25);
        let capped_words = cap(words.trim());
        assert!(
            capped_words.chars().count() <= LABEL,
            "word-cut label stays within cap: {capped_words}"
        );
        assert!(
            capped_words.ends_with("alpha…"),
            "word-cut label ends on a whole word: {capped_words}"
        );
        let leading_slash = format!("{} /{}", "word ".repeat(21).trim(), "x".repeat(40));
        let capped_slash = cap(&leading_slash);
        assert!(
            !capped_slash.ends_with("/…"),
            "leading slash after prose steps back to word boundary: {capped_slash}"
        );
    }
}
