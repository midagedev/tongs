//! The session list (Ctrl-O): the saved sessions of this folder as the UI's cards, newest first, each priced as its
//! resume card would price it after Enter.
//!
//! - **Only this folder's.** Enter opens a card's session with the tools granted to the folder the chat works in, so
//!   the list offers only the sessions whose journal records that folder (`Standing::Here`); sessions of other
//!   folders and ones whose journal records none are counted, never offered, and the UI says how many exist and
//!   where to find them (`tongs sessions`). What a card opens is an [`Admitted`], made by the one check that
//!   `--session` and `--continue` make too.
//! - **Price.** What a request on the session's active head reads again, by the core's [`price`] against what the
//!   session's journal says the engine holds: the resume card's price. A journal knows only its own requests, so once
//!   this chat has sent the engine a request of another session, the floor it backs is gone ([`elsewhere`]) and the
//!   price is the whole prompt, still an upper bound.
//! - **Facts the journal does not hold** are left empty, never made up, and the UI draws nothing for them: the model
//!   before the first request, the size where no reported count covers the path. The work folder is left empty too: every
//!   card of the list is of the folder the header names.
//! - **A journal that cannot be read** has no age, title or price, so it is no card; the chat says how many there are
//!   and `tongs sessions list` names them.

use std::cmp::Reverse;

use tongs_core::engine::EngineId;
use tongs_core::facts::EngineFacts;
use tongs_core::ids::SessionId;
use tongs_core::run::{Cached, Price, SessionError, price};
use tongs_core::tree::TreeView;
use tongs_core::workfolder::WorkFolder;
use tongs_tui::{LeftOut, Price as UiPrice, SessionCard, SessionId as CardId, Tokens};

use super::tree::{elsewhere, held_by_engine, ui_price};
use crate::sessions::{Admitted, NOTHING_ASKED, Refused};

/// The session list as the UI shows it, and the session each card opens.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listing {
    /// The cards, newest first; a card's id is its place here.
    pub(crate) cards: Vec<SessionCard>,
    /// The session of each card, by place, admitted to this folder.
    pub(crate) ids: Vec<Admitted>,
    /// How many journals could not be read.
    pub(crate) unreadable: usize,
    /// The sessions with turns the list does not offer: another folder's, and those that record no folder.
    pub(crate) left_out: LeftOut,
}

/// One journal as read for the list: its tree, or why it could not be read.
pub(crate) type Read = Result<TreeView, SessionError>;

/// The list of the sessions `read` that were started in `work`'s folder, at `now` (milliseconds since the epoch). `sent`
/// is the session whose request this chat sent the engine last, if any: every other session's floor is gone.
pub(crate) fn listing(
    read: Vec<Read>,
    sent: Option<SessionId>,
    work: &WorkFolder,
    engine: &EngineId,
    facts: &EngineFacts,
    now: u64,
) -> Listing {
    let mut unreadable = 0;
    let mut left_out = LeftOut::default();
    let mut views = Vec::with_capacity(read.len());
    for view in read {
        match view {
            // A session that never asked anything has nothing to go back to: it is not listed.
            Ok(view) if view.card().turns == 0 => {}
            Ok(view) => match Admitted::of(view.card(), work) {
                Ok(admitted) => views.push((views.len(), admitted, view)),
                // A session started with folders this chat does not grant is left out like one of another folder.
                Err(Refused::Elsewhere(_) | Refused::Roots(_)) => left_out.other_folders += 1,
                Err(Refused::Unrecorded) => left_out.unrecorded += 1,
            },
            Err(_) => unreadable += 1,
        }
    }
    // Newest first by the last change; the store's order (the order they were made in) stands among equals.
    tongs_core::sort::by(&mut views, |a, b| {
        (Reverse(a.2.card().last_activity), a.0).cmp(&(Reverse(b.2.card().last_activity), b.0))
    });
    let mut listing = Listing {
        cards: Vec::with_capacity(views.len()),
        ids: Vec::with_capacity(views.len()),
        unreadable,
        left_out,
    };
    for (place, (_, admitted, view)) in views.into_iter().enumerate() {
        let held = held_by_engine(sent, Some(admitted.session()));
        listing
            .cards
            .push(card(&view, place, held, engine, facts, now));
        listing.ids.push(admitted);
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
