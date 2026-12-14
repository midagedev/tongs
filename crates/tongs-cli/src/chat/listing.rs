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

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listing {
    pub(crate) cards: Vec<SessionCard>,
    pub(crate) ids: Vec<Admitted>,
    pub(crate) unreadable: usize,
    pub(crate) left_out: LeftOut,
}

pub(crate) type Read = Result<TreeView, SessionError>;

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
            Ok(view) if view.card().turns == 0 => {}
            Ok(view) => match Admitted::of(view.card(), work) {
                Ok(admitted) => views.push((views.len(), admitted, view)),
                Err(Refused::Elsewhere(_) | Refused::Roots(_)) => left_out.other_folders += 1,
                Err(Refused::Unrecorded) => left_out.unrecorded += 1,
            },
            Err(_) => unreadable += 1,
        }
    }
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
