//! The session list (Ctrl-O): the saved sessions as the UI's cards, newest first, each priced as its resume card
//! would price it after Enter.
//!
//! - **Price.** What a request on the session's active head reads again, by the core's [`price`] against what the
//!   session's journal says the engine holds: the resume card's price. A journal knows only its own requests, so once
//!   this chat has sent the engine a request of another session, the floor it backs is gone ([`elsewhere`]) and the
//!   price is the whole prompt, still an upper bound.
//! - **Facts the journal does not hold** are left empty, never made up, and the UI draws nothing for them: the work
//!   folder (a journal holds none), the model before the first request, the size where no reported count covers the
//!   path.
//! - **A journal that cannot be read** has no age, title or price, so it is no card; the chat says how many there are
//!   and `tongs sessions list` names them.

use std::cmp::Reverse;

use tongs_core::engine::EngineId;
use tongs_core::facts::EngineFacts;
use tongs_core::ids::SessionId;
use tongs_core::run::{Cached, Price, SessionError, price};
use tongs_core::tree::TreeView;
use tongs_tui::{Price as UiPrice, SessionCard, SessionId as CardId, Tokens};

use super::tree::{elsewhere, ui_price};
use crate::sessions::NOTHING_ASKED;

/// The session list as the UI shows it, and the session each card opens.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listing {
    /// The cards, newest first; a card's id is its place here.
    pub(crate) cards: Vec<SessionCard>,
    /// The session of each card, by place.
    pub(crate) ids: Vec<SessionId>,
    /// How many journals could not be read.
    pub(crate) unreadable: usize,
}

/// One journal as read for the list: its session, and its tree or why it could not be read.
pub(crate) type Read = (SessionId, Result<TreeView, SessionError>);

/// The list of the sessions `read`, at `now` (milliseconds since the epoch). `sent` is the session whose request this
/// chat sent the engine last, if any: every other session's floor is gone.
pub(crate) fn listing(
    read: Vec<Read>,
    sent: Option<SessionId>,
    engine: &EngineId,
    facts: &EngineFacts,
    now: u64,
) -> Listing {
    let mut unreadable = 0;
    let mut views = Vec::with_capacity(read.len());
    for (id, view) in read {
        match view {
            // A session that never asked anything has nothing to go back to: it is not listed.
            Ok(view) if view.card().turns == 0 => {}
            Ok(view) => views.push((id, view)),
            Err(_) => unreadable += 1,
        }
    }
    // Newest first by the last change; the store's order (the order they were made in) stands among equals.
    views.sort_by_key(|(_, view)| Reverse(view.card().last_activity));
    let mut listing = Listing {
        cards: Vec::with_capacity(views.len()),
        ids: Vec::with_capacity(views.len()),
        unreadable,
    };
    for (place, (id, view)) in views.into_iter().enumerate() {
        let held = sent.is_none_or(|sent| sent == id);
        listing
            .cards
            .push(card(&view, place, held, engine, facts, now));
        listing.ids.push(id);
    }
    listing
}

/// The card of `view` at `place` in the list: `held` when the engine may still hold what its journal says.
fn card(
    view: &TreeView,
    place: usize,
    held: bool,
    engine: &EngineId,
    facts: &EngineFacts,
    now: u64,
) -> SessionCard {
    let session = view.card();
    let tree = view.tree();
    let tip = tree.head(view.active());
    let priced = tip
        .and_then(|tip| price(tree, tip, &Cached::last_sent(tree, engine), facts))
        .map(|priced| if held { priced } else { elsewhere(priced) });
    SessionCard {
        id: CardId(u64::try_from(place).unwrap_or(u64::MAX)),
        title: if session.title.is_empty() {
            NOTHING_ASKED.to_owned()
        } else {
            session.title.clone()
        },
        folder: String::new(),
        model: session
            .last_engine
            .as_ref()
            .map_or_else(String::new, |last| last.served_model.as_str().to_owned()),
        age_secs: now.saturating_sub(session.last_activity.get()) / 1000,
        turns: session.turns,
        tokens: tip
            .and_then(|tip| view.node(tip))
            .and_then(|node| node.tokens)
            .map(|tokens| Tokens(tokens.get())),
        price: priced
            .as_ref()
            .map_or_else(UiPrice::default, |priced: &Price| ui_price(priced)),
    }
}

#[cfg(test)]
mod tests;
