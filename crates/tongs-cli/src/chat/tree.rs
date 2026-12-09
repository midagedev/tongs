//! The conversation tree as the chat shows it: the core's [`TreeView`] and its prices made into the UI's
//! [`TreeSnapshot`], what choosing each node does, the rule drawn when the active head moves, and the resume card.
//!
//! - **Nodes.** The overlay lists the places a conversation can stand: the root and other headers, each typed user
//!   message, and each answer that waits on no call. A tool call's halfway points are left out; a listed node hangs
//!   off its nearest listed ancestor.
//! - **Choosing.** Enter on an answer or a header goes there: a switch when a head names it, else a new head at it.
//!   Enter on a user message is edit-and-resend: a new head at the entry before the message, and the message's text in
//!   the composer. `r` on an answer retries it: a new head where its request ended, and the request sent again.
//! - **Prices.** Each node carries what its move would read again: the node's own price, and for a user message the
//!   price at its edit point. A price the core does not know is never shown as a number ([`ui_price`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use tongs_core::entry::{Entry, EntryBody, HeadName, Kind, Origin};
use tongs_core::events::Event;
use tongs_core::ids::EntryId;
use tongs_core::run::Price;
use tongs_core::tree::{Node, Tree, TreeView};
use tongs_core::units::Millis;
use tongs_tui::{NodeId, Price as TreePrice, Tokens, TreeNode, TreeSnapshot, UiEvent};

use super::restore::{Replay, replay_entries};

/// What choosing a node with Enter does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// Make this head the active one: the node is its entry.
    Switch(HeadName),
    /// Make a new head at the entry and stand there: the next message continues from it.
    Branch(EntryId),
    /// Edit-and-resend of a user message: a new head at `at`, the entry before the message, and `text` in the
    /// composer to edit and send.
    Edit {
        /// Where the new head is made.
        at: EntryId,
        /// The message's text.
        text: String,
    },
}

/// What a node of the overlay does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    /// Enter.
    pub(crate) target: Target,
    /// `r`: where a retry of the node's answer branches; `None` for a node that is not an answer.
    pub(crate) retry: Option<EntryId>,
}

/// The tree as the overlay shows it, and what its nodes do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    /// What the UI draws.
    pub(crate) snapshot: TreeSnapshot,
    /// What each node does; the active node has none.
    pub(crate) choices: BTreeMap<NodeId, Choice>,
    /// The name the next new head takes.
    pub(crate) unused: Option<HeadName>,
}

/// The active head moved: what the event said, kept until the tree after it is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    /// A new head at `at` (`Event::Branched`).
    Branched {
        /// The entry it names.
        at: EntryId,
        /// What the next request on it reads again.
        price: Price,
    },
    /// Another head is active (`Event::HeadSwitched`).
    Switched {
        /// The head that was active.
        from: HeadName,
        /// The head now active.
        head: HeadName,
        /// What the next request on it reads again.
        price: Price,
    },
}

impl Moved {
    /// The move `event` announces; `None` for any other event.
    pub(crate) fn of(event: &Event) -> Option<Self> {
        if let Event::Branched { at, price, .. } = event {
            Some(Self::Branched {
                at: *at,
                price: *price,
            })
        } else if let Event::HeadSwitched {
            from, head, price, ..
        } = event
        {
            Some(Self::Switched {
                from: from.clone(),
                head: head.clone(),
                price: *price,
            })
        } else {
            None
        }
    }
}

/// A refresh's result: the overlay's tree, what a move puts on screen, and the resume card.
#[derive(Debug, Default)]
pub(crate) struct Refreshed {
    /// The overlay's tree.
    pub(crate) shown: Shown,
    /// What the move the refresh was asked for puts on screen.
    pub(crate) drawn: Option<Drawn>,
    /// The resume card, when it was asked for and its price is known.
    pub(crate) card: Option<UiEvent>,
}

/// A refresh's result from the tree read and its prices (pure; the runtime reads both off the loop's thread).
pub(crate) fn refreshed(
    view: &TreeView,
    prices: &[(EntryId, Price)],
    moved: Option<&Moved>,
    card: bool,
) -> Refreshed {
    Refreshed {
        shown: shown(view, prices),
        drawn: moved.map(|moved| drawn(view, moved)),
        card: card.then(|| resume_card(view, prices)).flatten(),
    }
}

/// What the screen gets after a move: the rule where the paths part, and the turns of the new path past it.
#[derive(Debug, Default)]
pub(crate) struct Drawn {
    /// The fork rule; `None` when the core does not know what the engine keeps.
    pub(crate) rule: Option<UiEvent>,
    /// The entries of the new path past the parting, played as on a reopen; empty after a branch, whose path is the
    /// old one cut short.
    pub(crate) replay: Replay,
}

/// The UI's price of a move, when the core knows it: what it reads again (all of it with no floor) and that in
/// seconds when the engine's rate is a fact. `None` for a price the core does not know (`not_reported`, `unknown`):
/// the UI's price has no unknown yet, so such a node is left out of the overlay rather than shown with a number.
pub(crate) fn ui_price(price: &Price) -> Option<TreePrice> {
    let (reread, time) = match price {
        Price::Floor { reread, time, .. } => (*reread, *time),
        Price::NoFloor { prompt, time } => (*prompt, *time),
        Price::NotReported | Price::Unknown { .. } => return None,
    };
    Some(TreePrice {
        reread: Tokens(reread.get()),
        seconds: time.map(seconds),
    })
}

/// What the engine keeps warm for a move: the floor, or none with no floor; `None` when the core does not know.
pub(crate) fn kept(price: &Price) -> Option<Tokens> {
    match price {
        Price::Floor { floor, .. } => Some(Tokens(floor.get())),
        Price::NoFloor { .. } => Some(Tokens(0)),
        Price::NotReported | Price::Unknown { .. } => None,
    }
}

/// Whole seconds, rounded up: a wait of 300 ms is "≈ 1 s", never "≈ 0 s".
fn seconds(time: Millis) -> u32 {
    u32::try_from(time.get().div_ceil(1000)).unwrap_or(u32::MAX)
}

/// The node's id in the UI: its place in the view's nodes, which a journal only appends to.
fn node_id(index: usize) -> NodeId {
    NodeId(u64::try_from(index).unwrap_or(u64::MAX))
}

/// The text of a typed user message, for the overlay to list and the editor to take; `None` for any other entry.
fn typed(tree: &Tree, id: EntryId) -> Option<&str> {
    if let EntryBody::User(user) = &tree.get(id)?.body
        && user.origin == Origin::Typed
    {
        Some(&user.text)
    } else {
        None
    }
}

/// Whether the overlay lists `node`: a header, a typed user message, or an answer that waits on no call.
fn listed(tree: &Tree, node: &Node) -> bool {
    match node.kind {
        Kind::Header => true,
        Kind::User => typed(tree, node.id).is_some(),
        Kind::Assistant => node.waiting == 0,
        Kind::Tool
        | Kind::Partial
        | Kind::Refused
        | Kind::Head
        | Kind::Started
        | Kind::Fact
        | Kind::Policy => false,
    }
}

/// What choosing `node` does, and where its price is read: the node itself, or a user message's edit point.
fn choice(tree: &Tree, node: &Node) -> Option<(Choice, EntryId)> {
    if node.kind == Kind::User {
        let at = tree.edit_point(node.id)?;
        let text = typed(tree, node.id)?.to_owned();
        return Some((
            Choice {
                target: Target::Edit { at, text },
                retry: None,
            },
            at,
        ));
    }
    let target = node
        .heads
        .first()
        .map_or(Target::Branch(node.id), |head| Target::Switch(head.clone()));
    let retry = (node.kind == Kind::Assistant)
        .then(|| tree.retry_point(node.id))
        .flatten();
    Some((Choice { target, retry }, node.id))
}

/// The overlay's tree: the listed nodes with a known price, each under its nearest listed ancestor, and the active
/// node (the active head's entry, or its nearest listed ancestor), which is listed whatever its price, as the UI
/// shows it as "here".
pub(crate) fn shown(view: &TreeView, prices: &[(EntryId, Price)]) -> Shown {
    let tree = view.tree();
    let nodes = view.nodes();
    let by_entry: BTreeMap<EntryId, &Price> =
        prices.iter().map(|(id, price)| (*id, price)).collect();
    // The nearest listed ancestor-or-self of each entry, whatever its price, to find the active node.
    let mut nearest: BTreeMap<EntryId, usize> = BTreeMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let up = node.parent.and_then(|parent| nearest.get(&parent).copied());
        if listed(tree, node) {
            nearest.insert(node.id, index);
        } else if let Some(up) = up {
            nearest.insert(node.id, up);
        }
    }
    let active = tree
        .head(view.active())
        .and_then(|tip| nearest.get(&tip).copied());
    let mut shown = Shown {
        unused: tree.unused_head(),
        ..Shown::default()
    };
    // The nearest node the overlay keeps, of each entry.
    let mut kept: BTreeMap<EntryId, NodeId> = BTreeMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let up = node.parent.and_then(|parent| kept.get(&parent).copied());
        let here = active == Some(index);
        let entry = listed(tree, node)
            .then(|| choice(tree, node))
            .flatten()
            .and_then(|(choice, at)| {
                let price = by_entry.get(&at).and_then(|price| ui_price(price));
                match (price, here) {
                    (Some(price), _) => Some((Some(choice), price)),
                    // The UI writes "here" for the active node, never its price.
                    (None, true) => Some((None, TreePrice::default())),
                    (None, false) => None,
                }
            });
        let Some((choice, price)) = entry else {
            if let Some(up) = up {
                kept.insert(node.id, up);
            }
            continue;
        };
        let id = node_id(index);
        kept.insert(node.id, id);
        let label = if node.kind == Kind::User {
            format!("you: {}", node.label)
        } else {
            node.label.clone()
        };
        shown.snapshot.nodes.push(TreeNode {
            id,
            parent: up,
            label,
            turn: node.turn,
            price,
        });
        if here {
            shown.snapshot.active = id;
        } else if let Some(choice) = choice {
            shown.choices.insert(id, choice);
        }
    }
    shown
}

/// The last entry two paths share.
fn parting(old: &[EntryId], new: &[EntryId]) -> Option<EntryId> {
    old.iter()
        .zip(new)
        .take_while(|(a, b)| a == b)
        .last()
        .map(|(a, _)| *a)
}

/// What a move puts on screen, read from the tree after it: the fork rule at the entry where the old and the new
/// path part (its turn, and what the engine keeps), and for a switch the new path's entries past it.
pub(crate) fn drawn(view: &TreeView, moved: &Moved) -> Drawn {
    let (at, price, replay) = match moved {
        Moved::Branched { at, price } => (Some(*at), price, Replay::default()),
        Moved::Switched { from, head, price } => {
            let old = view.head_path(from).unwrap_or_default();
            let new = view.head_path(head).unwrap_or_default();
            let at = parting(&old, &new);
            let past: Vec<Arc<Entry>> = view
                .tree()
                .head_path(head)
                .unwrap_or_default()
                .into_iter()
                .skip_while(|entry| Some(entry.id) != at)
                .skip(1)
                .collect();
            (at, price, replay_entries(view.tree(), &past))
        }
    };
    let turn = at.and_then(|at| view.node(at)).map_or(0, |node| node.turn);
    Drawn {
        rule: kept(price).map(|kept_tokens| UiEvent::Forked {
            from_turn: turn,
            kept_tokens,
        }),
        replay,
    }
}

/// The resume card of a reopened session: its turns, and what the next request on the active head keeps warm and
/// reads again. `None` when the core does not know that price (the UI's card has no unknown yet).
pub(crate) fn resume_card(view: &TreeView, prices: &[(EntryId, Price)]) -> Option<UiEvent> {
    let tip = view.tree().head(view.active())?;
    let price = prices
        .iter()
        .find_map(|(id, price)| (*id == tip).then_some(price))?;
    let warm = kept(price)?;
    let will = ui_price(price)?;
    Some(UiEvent::Resumed {
        turns: view.card().turns,
        warm,
        will_reread: will.reread,
        seconds: will.seconds,
    })
}

#[cfg(test)]
mod tests;
