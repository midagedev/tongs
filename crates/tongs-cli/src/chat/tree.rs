use std::collections::BTreeMap;
use std::sync::Arc;

use tongs_core::entry::{Entry, EntryBody, HeadName, Kind, Origin, ToolResult, Why};
use tongs_core::events::Event;
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::outcome::Reused;
use tongs_core::run::{Price, Session, SessionError, Snapshot};
use tongs_core::speed::Ledger;
use tongs_core::tree::{Node, Tree, TreeView};
use tongs_core::units::{Millis, Tokens as CoreTokens};
use tongs_tui::{Held, NodeId, Price as TreePrice, Tokens, TreeNode, TreeSnapshot, UiEvent};

use super::restore::{Replay, replay_entries};
use super::todo;
use crate::speed::ledger_of;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Switch(HeadName),
    Branch(EntryId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) target: Target,
    pub(crate) edit: Option<EntryId>,
    pub(crate) retry: Option<(EntryId, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) snapshot: TreeSnapshot,
    pub(crate) choices: BTreeMap<NodeId, Choice>,
    pub(crate) unused: Option<HeadName>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    Branched { price: Price, from: Option<EntryId> },
    Switched { from: HeadName, head: HeadName },
}

impl Moved {
    pub(crate) fn of(event: &Event, from: Option<EntryId>) -> Option<Self> {
        if let Event::Branched { price, .. } = event {
            Some(Self::Branched {
                price: *price,
                from,
            })
        } else if let Event::HeadSwitched { from, head, .. } = event {
            Some(Self::Switched {
                from: from.clone(),
                head: head.clone(),
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Refreshed {
    pub(crate) shown: Shown,
    pub(crate) replay: Option<Replay>,
    pub(crate) tip: Option<EntryId>,
    pub(crate) card: Option<UiEvent>,
    pub(crate) title: String,
    pub(crate) used: Option<Tokens>,
    pub(crate) images: PathImages,
    pub(crate) speeds: Option<Ledger>,
    pub(crate) shed: bool,
}

pub(crate) fn refreshed(
    view: &TreeView,
    prices: &[(EntryId, Price)],
    moved: Option<&Moved>,
    card: bool,
) -> Refreshed {
    let tip = view.tree().head(view.active());
    Refreshed {
        shown: shown(view, prices),
        replay: moved.and_then(|moved| switched(view, moved)),
        tip,
        card: card.then(|| resume_card(view, prices)),
        title: view.card().title.clone(),
        used: last_prompt(&view.tree().path()).map(|tokens| Tokens(tokens.get())),
        images: path_images(&view.tree().path()),
        speeds: Some(ledger_of(&view.tree().path())),
        shed: false,
    }
}

pub(crate) fn live_refreshed(snapshot: &Snapshot) -> Refreshed {
    let tree = snapshot.live_tree();
    let projected = tree.active_projected();
    let card = snapshot.card();
    Refreshed {
        shown: live_shown(tree, &projected),
        replay: None,
        tip: tree.head(tree.active()),
        card: None,
        title: card.title,
        used: last_prompt(&projected).map(|tokens| Tokens(tokens.get())),
        images: path_images(&projected),
        speeds: None,
        shed: !tree.is_hydrated(),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PathImages {
    pub(crate) sent: usize,
    pub(crate) uncounted: usize,
}

impl PathImages {
    pub(crate) const fn grown(self, added: usize) -> Self {
        Self {
            sent: self.sent.saturating_add(added),
            uncounted: self.uncounted.saturating_add(added),
        }
    }

    pub(crate) const fn counted(self) -> Self {
        Self {
            sent: self.sent,
            uncounted: 0,
        }
    }
}

fn images_of(entry: &Entry) -> usize {
    match &entry.body {
        EntryBody::User(user) => usize::from(user.image.is_some()),
        EntryBody::Tool(tool) => tool.result.images().len(),
        EntryBody::Header(_)
        | EntryBody::Assistant(_)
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
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_)
        | EntryBody::Policy(_) => 0,
    }
}

pub(crate) fn path_images(path: &[Arc<Entry>]) -> PathImages {
    let sent_from = path
        .iter()
        .enumerate()
        .rev()
        .find_map(|(at, entry)| match &entry.body {
            EntryBody::Header(header) => match &header.why {
                Why::Compaction(compaction) => path
                    .iter()
                    .position(|kept| kept.id == compaction.tail_start)
                    .or(Some(at)),
                Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
            },
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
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
            | EntryBody::Policy(_)
            | EntryBody::Hook(_) => None,
        })
        .unwrap_or(0);
    let sent: usize = path
        .iter()
        .skip(sent_from)
        .map(|entry| images_of(entry))
        .sum();
    let mut after = 0;
    let mut counted = false;
    for entry in path.iter().rev() {
        let stop = match &entry.body {
            EntryBody::Assistant(answer) => {
                matches!(answer.usage.reused, Reused::Reported { .. })
            }
            EntryBody::Header(header) => matches!(header.why, Why::Compaction(_)),
            EntryBody::User(_)
            | EntryBody::Tool(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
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
            | EntryBody::Policy(_)
            | EntryBody::Hook(_) => false,
        };
        if stop {
            counted = matches!(entry.body, EntryBody::Assistant(_));
            break;
        }
        after += images_of(entry);
    }
    let uncounted = if counted { after } else { sent };
    PathImages {
        sent,
        uncounted: uncounted.min(sent),
    }
}

pub(crate) fn last_prompt(path: &[Arc<Entry>]) -> Option<CoreTokens> {
    path.iter().rev().find_map(|entry| match &entry.body {
        EntryBody::Assistant(answer) => Some(match answer.usage.reused {
            Reused::Reported { prompt, .. } => Some(prompt),
            Reused::NotReported => None,
        }),
        EntryBody::Header(header) => match header.why {
            Why::Compaction(_) => Some(None),
            Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
        },
        EntryBody::User(_)
        | EntryBody::Command(_)
        | EntryBody::Note(_)
        | EntryBody::Hook(_)
        | EntryBody::Cut(_)
        | EntryBody::Tool(_)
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
        | EntryBody::Policy(_) => None,
    })?
}

pub(crate) fn ui_price(price: &Price) -> TreePrice {
    let (reread, kept, time) = match price {
        Price::Floor {
            reread,
            floor,
            time,
            ..
        } => (Some(*reread), Some(*floor), *time),
        Price::NoFloor { prompt, time } => (Some(*prompt), Some(CoreTokens::new(0)), *time),
        Price::NotReported | Price::Unknown { .. } | Price::ImageUnavailable { .. } => {
            (None, None, None)
        }
    };
    TreePrice {
        reread: reread.map(|tokens| Tokens(tokens.get())),
        kept: kept.map(|tokens| Tokens(tokens.get())),
        seconds: time.map(seconds),
    }
}

pub(crate) const fn elsewhere(price: Price) -> Price {
    match price {
        Price::Floor { prompt, .. } => Price::NoFloor { prompt, time: None },
        Price::NoFloor { .. }
        | Price::NotReported
        | Price::Unknown { .. }
        | Price::ImageUnavailable { .. } => price,
    }
}

pub(crate) fn held_by_engine(sent: Option<SessionId>, session: Option<SessionId>) -> bool {
    sent.is_none_or(|sent| Some(sent) == session)
}

pub(crate) async fn reopened_held(
    session: &Session,
    engine_holds: bool,
) -> Result<Held, SessionError> {
    let snapshot = session.snapshot()?;
    let Some(tip) = snapshot.live_tree().head(snapshot.live_tree().active()) else {
        return Ok(Held::Empty);
    };
    let price = snapshot.price(tip).await?;
    Ok(held_by_price(price, engine_holds))
}

pub(crate) fn held_by_price(price: Option<Price>, engine_holds: bool) -> Held {
    price.map_or(Held::Unknown, |price| {
        let price = if engine_holds {
            price
        } else {
            elsewhere(price)
        };
        Held::of(ui_price(&price))
    })
}

pub(crate) fn kept(price: &Price) -> Option<Tokens> {
    match price {
        Price::Floor { floor, .. } => Some(Tokens(floor.get())),
        Price::NoFloor { .. } => Some(Tokens(0)),
        Price::NotReported | Price::Unknown { .. } | Price::ImageUnavailable { .. } => None,
    }
}

fn seconds(time: Millis) -> u32 {
    u32::try_from(time.get().div_ceil(1000)).unwrap_or(u32::MAX)
}

fn node_id(index: usize) -> NodeId {
    NodeId(u64::try_from(index).unwrap_or(u64::MAX))
}

fn typed(tree: &Tree, id: EntryId) -> Option<&str> {
    if let EntryBody::User(user) = &tree.get(id)?.body
        && user.origin == Origin::Typed
    {
        Some(&user.text)
    } else {
        None
    }
}

const fn listed(node: &Node, continued: bool) -> bool {
    match node.kind {
        Kind::Header => true,
        Kind::User | Kind::Command | Kind::Cut | Kind::Assistant | Kind::Tool => !continued,
        Kind::Note
        | Kind::Hook
        | Kind::Partial
        | Kind::Refused
        | Kind::Empty
        | Kind::Head
        | Kind::Started
        | Kind::Fact
        | Kind::Policy
        | Kind::Engine
        | Kind::Inbox
        | Kind::Todo
        | Kind::HookEffect => false,
    }
}

fn above_notes<'a>(node: &Node, by_id: &BTreeMap<EntryId, &'a Node>) -> Option<&'a Node> {
    let mut at = node.parent;
    while let Some(parent) = at.and_then(|id| by_id.get(&id).copied()) {
        if !matches!(parent.kind, Kind::Note | Kind::Hook) {
            return Some(parent);
        }
        at = parent.parent;
    }
    None
}

fn turn_messages(
    view: &TreeView,
    from: EntryId,
    turn: u32,
    parents: &BTreeMap<EntryId, (Option<EntryId>, u32)>,
) -> Vec<EntryId> {
    let mut messages = Vec::new();
    let mut at = Some(from);
    while let Some(id) = at {
        let Some(&(parent, entry_turn)) = parents.get(&id) else {
            break;
        };
        if entry_turn != turn {
            break;
        }
        if typed(view.tree(), id).is_some() {
            messages.push(id);
        }
        at = parent;
    }
    messages.reverse();
    messages
}

pub(crate) fn shown(view: &TreeView, prices: &[(EntryId, Price)]) -> Shown {
    let tree = view.tree();
    let nodes = view.nodes();
    let by_entry: BTreeMap<EntryId, &Price> =
        prices.iter().map(|(id, price)| (*id, price)).collect();
    let parents: BTreeMap<EntryId, (Option<EntryId>, u32)> = nodes
        .iter()
        .map(|node| (node.id, (node.parent, node.turn)))
        .collect();
    let by_id: BTreeMap<EntryId, &Node> = nodes.iter().map(|node| (node.id, node)).collect();
    let continued: std::collections::BTreeSet<EntryId> = nodes
        .iter()
        .filter(|node| !matches!(node.kind, Kind::Note | Kind::Hook))
        .filter_map(|node| {
            let above = above_notes(node, &by_id)?;
            (above.turn == node.turn).then_some(above.id)
        })
        .collect();
    let mut shown = Shown {
        unused: tree.unused_head(),
        ..Shown::default()
    };
    let mut kept: BTreeMap<EntryId, NodeId> = BTreeMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let up = node.parent.and_then(|parent| kept.get(&parent).copied());
        if !listed(node, continued.contains(&node.id)) {
            if let Some(up) = up {
                kept.insert(node.id, up);
            }
            continue;
        }
        let id = node_id(index);
        kept.insert(node.id, id);
        let messages = if node.kind == Kind::Header {
            Vec::new()
        } else {
            turn_messages(view, node.id, node.turn, &parents)
        };
        let texts: Vec<&str> = messages
            .iter()
            .filter_map(|&message| typed(tree, message))
            .collect();
        let label = messages
            .first()
            .and_then(|&first| view.node(first))
            .map_or_else(|| node.label.clone(), |first| first.label.clone());
        shown.snapshot.nodes.push(TreeNode {
            id,
            parent: up,
            label,
            turn: node.turn,
            tokens: node.tokens.map(|tokens| Tokens(tokens.get())),
            price: by_entry
                .get(&node.id)
                .map_or_else(TreePrice::default, |price| ui_price(price)),
            prompt: (!texts.is_empty()).then(|| texts.join("\n")),
        });
        let retry = (node.kind == Kind::Assistant)
            .then(|| tree.retry_point(node.id))
            .flatten()
            .map(|at| (at, node.turn.saturating_sub(1)));
        shown.choices.insert(
            id,
            Choice {
                target: node
                    .heads
                    .first()
                    .map_or(Target::Branch(node.id), |head| Target::Switch(head.clone())),
                edit: messages.first().and_then(|&first| tree.edit_point(first)),
                retry,
            },
        );
    }
    if let Some(active) = tree
        .head(view.active())
        .and_then(|tip| kept.get(&tip).copied())
    {
        shown.snapshot.active = active;
    }
    shown
}

fn live_shown(tree: &Tree, projected: &[Arc<Entry>]) -> Shown {
    let mut shown = Shown {
        unused: tree.unused_head(),
        ..Shown::default()
    };
    let heads_by_entry: BTreeMap<EntryId, HeadName> = {
        let mut map = BTreeMap::new();
        for (name, id) in tree.heads() {
            map.entry(id).or_insert_with(|| name.clone());
        }
        map
    };
    let mut prev_listed: Option<NodeId> = None;
    for (idx, entry) in projected.iter().enumerate() {
        let turn = tree.turn_of(entry.id).unwrap_or(0);
        let next_turn = projected
            .get(idx + 1..)
            .unwrap_or_default()
            .iter()
            .find(|later| !matches!(later.kind(), Kind::Note | Kind::Hook))
            .and_then(|later| tree.turn_of(later.id));
        let continued = entry.kind() != Kind::Header && next_turn == Some(turn);
        let is_listed = match entry.kind() {
            Kind::Header => true,
            Kind::User | Kind::Command | Kind::Cut | Kind::Assistant | Kind::Tool => !continued,
            Kind::Note
            | Kind::Partial
            | Kind::Refused
            | Kind::Empty
            | Kind::Head
            | Kind::Started
            | Kind::Fact
            | Kind::Policy
            | Kind::Engine
            | Kind::Inbox
            | Kind::Todo
            | Kind::HookEffect
            | Kind::Hook => false,
        };
        if !is_listed {
            continue;
        }
        let id = node_id(tree.path_node_index(entry.id).unwrap_or(idx));
        let mut messages: Vec<&Arc<Entry>> = Vec::new();
        if entry.kind() != Kind::Header {
            for earlier in projected.get(..=idx).unwrap_or_default().iter().rev() {
                if tree.turn_of(earlier.id) != Some(turn) {
                    break;
                }
                if matches!(&earlier.body, EntryBody::User(user) if user.origin == Origin::Typed) {
                    messages.push(earlier);
                }
            }
            messages.reverse();
        }
        let texts: Vec<&str> = messages
            .iter()
            .filter_map(|e| match &e.body {
                EntryBody::User(user) if user.origin == Origin::Typed => Some(user.text.as_str()),
                EntryBody::Header(_)
                | EntryBody::User(_)
                | EntryBody::Assistant(_)
                | EntryBody::Tool(_)
                | EntryBody::Command(_)
                | EntryBody::Cut(_)
                | EntryBody::Note(_)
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
                | EntryBody::HookEffect(_)
                | EntryBody::Hook(_) => None,
            })
            .collect();
        let label = texts
            .first()
            .map_or_else(|| live_label(entry), |text| short_line(text));
        let tokens = live_tokens(entry);
        shown.snapshot.nodes.push(TreeNode {
            id,
            parent: prev_listed,
            label,
            turn,
            tokens,
            price: TreePrice::default(),
            prompt: (!texts.is_empty()).then(|| texts.join("\n")),
        });
        let retry = (entry.kind() == Kind::Assistant)
            .then(|| tree.retry_point(entry.id))
            .flatten()
            .map(|at| (at, turn.saturating_sub(1)));
        shown.choices.insert(
            id,
            Choice {
                target: heads_by_entry
                    .get(&entry.id)
                    .map_or(Target::Branch(entry.id), |head| {
                        Target::Switch(head.clone())
                    }),
                edit: messages.first().and_then(|first| tree.edit_point(first.id)),
                retry,
            },
        );
        prev_listed = Some(id);
        shown.snapshot.active = id;
    }
    shown
}

fn live_tokens(entry: &Entry) -> Option<Tokens> {
    match &entry.body {
        EntryBody::Assistant(assistant) => {
            match (assistant.usage.reused, assistant.usage.completion) {
                (Reused::Reported { prompt, .. }, Some(completion)) => {
                    prompt.checked_add(completion).map(|t| Tokens(t.get()))
                }
                (Reused::Reported { .. } | Reused::NotReported, _) => None,
            }
        }
        EntryBody::Header(_)
        | EntryBody::User(_)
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
    }
}

fn short_line(text: &str) -> String {
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    match first.char_indices().nth(120) {
        None => first.to_owned(),
        Some((end, _)) => {
            let mut out = first.get(..end).unwrap_or_default().to_owned();
            out.pop();
            out.push('…');
            out
        }
    }
}

fn live_label(entry: &Entry) -> String {
    match &entry.body {
        EntryBody::Header(header) => match &header.why {
            Why::Start => "start".to_owned(),
            Why::Compaction(_) => "compaction".to_owned(),
            Why::Tools => "tools changed".to_owned(),
            Why::System => "system text changed".to_owned(),
            Why::Settings => "settings changed".to_owned(),
            Why::Wire => "wire profile changed".to_owned(),
        },
        EntryBody::User(user) => short_line(&user.text),
        EntryBody::Assistant(assistant) => {
            let text = short_line(&assistant.answer.text);
            if !text.is_empty() {
                text
            } else if !assistant.answer.calls.is_empty() {
                let names: Vec<&str> = assistant
                    .answer
                    .calls
                    .iter()
                    .map(|call| call.name.as_str())
                    .collect();
                short_line(&format!("calls {}", names.join(", ")))
            } else {
                short_line(&assistant.answer.reasoning)
            }
        }
        EntryBody::Tool(tool) => match &tool.result {
            ToolResult::Output { text, .. } => short_line(text),
            ToolResult::Error { name, .. } => name.as_str().to_owned(),
            ToolResult::Rejected { .. } => "rejected".to_owned(),
            ToolResult::Cancelled => "cancelled".to_owned(),
            ToolResult::NotRun => "not_run".to_owned(),
            ToolResult::Interrupted => "interrupted".to_owned(),
        },
        EntryBody::Command(command) => short_line(&format!("ran {}", short_line(&command.command))),
        EntryBody::Cut(cut) => short_line(&cut.answer.text),
        EntryBody::Note(note) => short_line(&format!("note: {}", note.note)),
        EntryBody::Hook(hook) => short_line(&format!("hook: {}", hook.event.name())),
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

fn parting(old: &[EntryId], new: &[EntryId]) -> Option<EntryId> {
    old.iter()
        .zip(new)
        .take_while(|(a, b)| a == b)
        .last()
        .map(|(a, _)| *a)
}

pub(crate) fn switched(view: &TreeView, moved: &Moved) -> Option<Replay> {
    let old: Vec<EntryId> = match moved {
        Moved::Switched { from, .. } => view.head_path(from)?,
        Moved::Branched { from, .. } => view
            .tree()
            .path_to((*from)?)?
            .iter()
            .map(|entry| entry.id)
            .collect(),
    };
    let new = view.tree().head_path(view.active()).unwrap_or_default();
    let ids: Vec<EntryId> = new.iter().map(|entry| entry.id).collect();
    let at = parting(&old, &ids);
    let parted = new
        .iter()
        .position(|entry| Some(entry.id) == at)
        .map_or(0, |at| at + 1);
    let (shared, past) = new.split_at(parted.min(new.len()));
    let mut replay = replay_entries(view.tree(), past);
    replay.todo = todo::now_list(view.tree(), shared);
    Some(replay)
}

pub(crate) fn resume_card(view: &TreeView, prices: &[(EntryId, Price)]) -> UiEvent {
    let price = view.tree().head(view.active()).and_then(|tip| {
        prices
            .iter()
            .find_map(|(id, price)| (*id == tip).then_some(price))
    });
    let will = price.map_or_else(TreePrice::default, ui_price);
    UiEvent::Resumed {
        turns: view.card().turns,
        warm: price.and_then(kept),
        will_reread: will.reread,
        seconds: will.seconds,
    }
}

#[cfg(test)]
mod tests;
