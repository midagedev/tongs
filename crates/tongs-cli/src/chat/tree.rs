//! The conversation tree as the chat shows it: the core's [`TreeView`] and its prices made into the UI's
//! [`TreeSnapshot`], what each node's keys do, what a move puts on screen, and the resume card.
//!
//! - **Nodes.** A UI node is a turn: the place its run ended, where the conversation can stand. The overlay lists the
//!   root and each entry whose turn goes on in none of its path children: a turn's last answer, or the call or the
//!   message a stopped run ended at. The entries inside a turn (its message, the answers that called tools, the
//!   calls) are left out; a listed node hangs off its nearest listed ancestor, so its parent is the turn before it.
//! - **Words.** A node's label is its turn's message (the root's is its own), and its prompt is the turn's typed
//!   messages whole, which an edit sends again in their place.
//! - **Keys.** Enter goes to the node: a switch when a head names it, else a new head at it. `e` edits its turn's
//!   prompt: a new head at the entry before the turn's messages, and the edited text sent there. `r` on an answer
//!   retries it: a new head where its request ended, and the request sent again.
//! - **Prices.** Each node carries what a move to it would read again, an upper bound (the engine may keep more than
//!   the reuse fact backs); a price the core does not know is shown as unknown, never as a number ([`ui_price`]), and
//!   its node stays listed and reachable. Once this chat has sent the engine another session's request, the floors
//!   the journal backs are gone ([`elsewhere`]).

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

/// Where Enter on a node goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// Make this head the active one: the node is its entry.
    Switch(HeadName),
    /// Make a new head at the entry and stand there: the next message continues from it.
    Branch(EntryId),
}

/// What a node's keys do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    /// Enter.
    pub(crate) target: Target,
    /// `e`: where an edit of the turn's prompt branches; `None` for a node with no typed message (the root).
    pub(crate) edit: Option<EntryId>,
    /// `r`: where a retry of the node's answer branches, and the turn the new branch starts after (the fork rule
    /// names it): the one before the node's, as for an edit, since the new answer is a turn beside the old one;
    /// `None` for a node that is not an answer.
    pub(crate) retry: Option<(EntryId, u32)>,
}

/// The tree as the overlay shows it, and what its nodes do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    /// What the UI draws.
    pub(crate) snapshot: TreeSnapshot,
    /// What each node does.
    pub(crate) choices: BTreeMap<NodeId, Choice>,
    /// The name the next new head takes.
    pub(crate) unused: Option<HeadName>,
}

/// The active head moved: what the event said, kept until the move's job returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    /// A new head at `at` (`Event::Branched`).
    Branched {
        /// What the next request on it reads again.
        price: Price,
        /// The tip of the path on screen before the move; `None` before the tree was first read.
        from: Option<EntryId>,
    },
    /// Another head is active (`Event::HeadSwitched`).
    Switched {
        /// The head that was active.
        from: HeadName,
        /// The head now active.
        head: HeadName,
    },
}

impl Moved {
    /// The move `event` announces, made from the path whose tip is `from`; `None` for any other event.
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

/// A refresh's result: the overlay's tree, what a switch puts on screen, the resume card, and the status line's
/// facts.
#[derive(Debug, Default)]
pub(crate) struct Refreshed {
    /// The overlay's tree.
    pub(crate) shown: Shown,
    /// The entries of the path a move went to, past where it parts from the old one, played as on a reopen.
    pub(crate) replay: Option<Replay>,
    /// The tip of the active path: where the next move starts from.
    pub(crate) tip: Option<EntryId>,
    /// The resume card, when it was asked for.
    pub(crate) card: Option<UiEvent>,
    /// The session's title; empty until it has one.
    pub(crate) title: String,
    /// The last request's prompt on the active path, as the engine counted it ([`last_prompt`]); `None` where none did.
    pub(crate) used: Option<Tokens>,
    /// The images the next request on the active path carries, and how many of them no counted answer follows
    /// ([`path_images`]).
    pub(crate) images: PathImages,
    /// The answered requests of the active path with what each measured, for `/stats` (`None` on a light live refresh
    /// that did not hydrate shed entries, leaving the controller's live ledger intact).
    pub(crate) speeds: Option<Ledger>,
    /// Whether `shown` covers only the active live window because older entries remain shed; opening `/tree` then
    /// triggers a full hydrated refresh on demand.
    pub(crate) shed: bool,
}

/// A refresh's result from the tree read and its prices, both of one snapshot (pure; the runtime works it out off the
/// loop's thread).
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

/// A bounded, in-memory refresh built purely from `snapshot`'s live projection window without hydrating shed entries
/// or walking full-tree switch prices: used after normal turns while `/tree` is closed.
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

/// The images on a path, for the meter and the policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PathImages {
    /// The images the next request carries: those of the entries it sends (the kept turn and what follows the last
    /// compaction, or the whole path with none).
    pub(crate) sent: usize,
    /// Of those, the ones after the last answer that reported a count: the engine has not counted their tokens yet.
    pub(crate) uncounted: usize,
}

impl PathImages {
    /// The tally after `added` more images were returned by a call of the run on screen: the request that follows
    /// carries them, and no count holds them.
    pub(crate) const fn grown(self, added: usize) -> Self {
        Self {
            sent: self.sent.saturating_add(added),
            uncounted: self.uncounted.saturating_add(added),
        }
    }

    /// The tally once a request's answer reported its count: it held every image sent before it.
    pub(crate) const fn counted(self) -> Self {
        Self {
            sent: self.sent,
            uncounted: 0,
        }
    }
}

/// How many images a `user` or `tool` entry holds.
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

/// The images of the request a path sends next: those of the entries the projection sends (from the kept turn of the
/// last compaction, or all), and of them the ones no answer that reported a count follows. Pure, from the path alone.
pub(crate) fn path_images(path: &[Arc<Entry>]) -> PathImages {
    // The entries a request carries: with a compaction, from the first of its kept turn to the end (the entries between the
    // kept turn and the header are sent, the header stands for the rest).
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
    // Walking back from the tip, the images stand uncounted until an answer that reported a count: it held every image
    // before it. With none before the last compaction's header (or the path's start), no request has counted what is
    // sent now, so all of it stands uncounted.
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

/// The prompt of the last request on `path` (root first), as the engine counted it: the nearest answer back from the tip
/// that reported one. Never the prompt and the completion together (a template may leave an answer's reasoning out of the
/// next request, so their sum would count tokens that are not sent), and never an estimate: `None` when the last answer
/// reported no count, when the path has no answer, and when a compaction comes first walking back from the tip, since what
/// is sent now is the summary and the kept turn, not what that request read.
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

/// The UI's price of a move: what it reads again at most (all of the prompt with no floor), what the engine keeps (the
/// floor, none with no floor), and the re-read in seconds when the engine's rate is a fact; unknown (`reread: None`) for
/// a price the core does not know (`not_reported`, `unknown`, `image_unavailable`).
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

/// `price` once the engine holds another session's request (this chat sent it one since): the journal's floor is
/// gone, so all of the prompt may be read again. The time is dropped with the floor (it was the floor's re-read);
/// a price with no floor or no count stays as it is.
pub(crate) const fn elsewhere(price: Price) -> Price {
    match price {
        Price::Floor { prompt, .. } => Price::NoFloor { prompt, time: None },
        Price::NoFloor { .. }
        | Price::NotReported
        | Price::Unknown { .. }
        | Price::ImageUnavailable { .. } => price,
    }
}

/// Whether the engine may still hold what the journal of `session` says: the chat sent it no other session's request.
/// `sent` is the session whose request the chat sent the engine last, if any; with none sent, every session is held. The
/// one place that says so: the opening picture's Gleed, the resume card after it and the session list's prices all
/// read it, so they cannot disagree about one session.
pub(crate) fn held_by_engine(sent: Option<SessionId>, session: Option<SessionId>) -> bool {
    sent.is_none_or(|sent| Some(sent) == session)
}

/// What the opening picture says of a session just reopened: the price of the next request on its active head,
/// as the session list reads a card's and the resume card says it ([`Held::of`] over [`ui_price`]), with the floor
/// gone ([`elsewhere`]) unless the engine still holds this session's ([`held_by_engine`]). A session with no head has
/// nothing to hold; one whose price the core does not know holds something of unknown heat. A new session is
/// [`Held::Empty`], which needs no read.
///
/// # Errors
///
/// [`SessionError::Busy`] while a run is on, which a session just opened has none of.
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

/// What the opening picture says of a reopened session whose next request is priced `price`: the price as the resume card reads
/// it, with the floor gone unless the engine still holds this session's (`engine_holds`); no price at all is unknown.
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

/// What the engine keeps warm for a move: the floor, or none with no floor; `None` when the core does not know.
pub(crate) fn kept(price: &Price) -> Option<Tokens> {
    match price {
        Price::Floor { floor, .. } => Some(Tokens(floor.get())),
        Price::NoFloor { .. } => Some(Tokens(0)),
        Price::NotReported | Price::Unknown { .. } | Price::ImageUnavailable { .. } => None,
    }
}

/// Whole seconds, rounded up: a wait of 300 ms is "~ 1 s", never "~ 0 s".
fn seconds(time: Millis) -> u32 {
    u32::try_from(time.get().div_ceil(1000)).unwrap_or(u32::MAX)
}

/// The node's id in the UI: its place in the view's nodes, which a journal only appends to.
fn node_id(index: usize) -> NodeId {
    NodeId(u64::try_from(index).unwrap_or(u64::MAX))
}

/// The text of a typed user message; `None` for any other entry.
fn typed(tree: &Tree, id: EntryId) -> Option<&str> {
    if let EntryBody::User(user) = &tree.get(id)?.body
        && user.origin == Origin::Typed
    {
        Some(&user.text)
    } else {
        None
    }
}

/// Whether the overlay lists `node`, given whether a path child goes on in its turn: a header, or an entry its turn
/// ends at.
const fn listed(node: &Node, continued: bool) -> bool {
    match node.kind {
        Kind::Header => true,
        // A cut answer is listed as an answer is: the turn it ends, a place to write on from.
        Kind::User | Kind::Command | Kind::Cut | Kind::Assistant | Kind::Tool => !continued,
        // A context note is tongs's, not a step a person took: the overlay and its breadcrumb skip it, as they skip a
        // `partial`. It stays in the journal and as the dim row of the transcript. A head that is a note (a run that
        // stopped before its request) is shown at the nearest listed entry above it.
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

/// The nearest ancestor of `node` that is not a note: its parent, or the parent's parent when that is a note, and so on.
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

/// A turn's typed messages, oldest first, walked up from `from` while the turn lasts.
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

/// The overlay's tree: the listed nodes, each under its nearest listed ancestor, every one with its price (unknown
/// where the core does not know it), and the active node: the active head's entry, or its nearest listed ancestor.
pub(crate) fn shown(view: &TreeView, prices: &[(EntryId, Price)]) -> Shown {
    let tree = view.tree();
    let nodes = view.nodes();
    let by_entry: BTreeMap<EntryId, &Price> =
        prices.iter().map(|(id, price)| (*id, price)).collect();
    let parents: BTreeMap<EntryId, (Option<EntryId>, u32)> = nodes
        .iter()
        .map(|node| (node.id, (node.parent, node.turn)))
        .collect();
    // The entries a path child goes on from in the same turn. A note is no step (see [`listed`]), so a child that follows
    // one goes on from the entry above the note, and a note itself goes on from nothing.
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
    // The nearest listed ancestor-or-self of each entry.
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

/// A bounded [`Shown`] covering only the active path's live projection window (`projected`), using the same [`NodeId`]
/// numbering as [`shown`] so the status bar breadcrumb steps cleanly without keeping the full history in `TreeModel`.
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

/// Total tokens reported on an assistant entry for a live-window node.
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

/// First non-blank line of `text`, capped to 120 characters for breadcrumb labels.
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

/// Short label for a live-window entry when no typed user prompt opened its turn.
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

/// The last entry two paths share.
fn parting(old: &[EntryId], new: &[EntryId]) -> Option<EntryId> {
    old.iter()
        .zip(new)
        .take_while(|(a, b)| a == b)
        .last()
        .map(|(a, _)| *a)
}

/// What a move puts on screen after the UI's switch line, read from the tree after it: the new path's entries past
/// where it parts from the old one. A branch back along the path on screen has none (the path is the old one cut
/// short); a branch onto another path has that path's turns, as a switch does. `None` when the old path is not known.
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
    // The rows past the parting start from the list the journal holds there, which the screen's own may not be: the
    // old path may have changed the list after the parting.
    replay.todo = todo::now_list(view.tree(), shared);
    Some(replay)
}

/// The resume card of a reopened session: its turns, and what the next request on the active head keeps warm and
/// reads again, each unknown where the core does not know it.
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
