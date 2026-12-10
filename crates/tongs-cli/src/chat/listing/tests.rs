//! The session list's cards, from real journals: two sessions run through the harness against the fake server under
//! a reuse fact, one never asked anything (not listed), and one that cannot be read; and the folders: a list holds only
//! the sessions started in the folder the chat works in, and counts the rest.

use std::fs;

use tongs_core::engine::CancellationToken;
use tongs_core::ids::SessionId;
use tongs_core::run::{Cached, Price, SessionSpec, UserInput, price, prices};
use tongs_core::workfolder::WorkFolder;
use tongs_fake::{FakeServer, Profile, Reply};
use tongs_tui::{LeftOut, SessionId as CardId, UiEvent};

use super::{Listing, listing};
use crate::chat::tests::journals::{Dir, harness};
use crate::chat::tree::{elsewhere, resume_card, ui_price};

/// The sessions the cards of `list` open, by place.
fn sessions_of(list: &Listing) -> Vec<SessionId> {
    list.ids.iter().map(|admitted| admitted.session()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_newest_first_priced_as_each_resume_card_and_says_nothing_it_does_not_know() {
    let dir = Dir::new("listing");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("Hello.")])
        .start()
        .await
        .unwrap();
    let (harness, _store, engine) = harness(&dir.0, &fake, Some("live-append:1")).await;
    let work = WorkFolder::new([dir.0.join("work")]).unwrap();
    let asked = harness
        .new_session(SessionSpec::new().work(work.clone()))
        .await
        .unwrap();
    asked
        .prompt(UserInput::typed("say hello"), CancellationToken::new())
        .await
        .unwrap();
    let empty = harness
        .new_session(SessionSpec::new().work(work.clone()))
        .await
        .unwrap();
    let gone = SessionId::from_bytes([7; 16]);
    let facts = harness.facts(&engine).await.unwrap();
    let asked_view = harness.view_session(&asked.id()).await.unwrap();
    let now = asked_view.card().last_activity.get() + 120_000;
    let read = || async {
        vec![
            (asked.id(), harness.view_session(&asked.id()).await),
            (gone, harness.view_session(&gone).await),
            (empty.id(), harness.view_session(&empty.id()).await),
        ]
    };

    let list = listing(read().await, None, &work, &engine, &facts, now);
    assert_eq!(
        (sessions_of(&list).as_slice(), list.unreadable),
        ([asked.id()].as_slice(), 1),
        "a session that never asked anything is not listed, and the journal that cannot be read is counted, not \
         carded"
    );
    assert_eq!(
        list.cards.iter().map(|card| card.id).collect::<Vec<_>>(),
        [CardId(0)],
        "a card's id is its place"
    );
    let card = &list.cards[0];
    assert_eq!(
        (
            card.title.as_str(),
            card.folder.as_str(),
            card.model.as_str(),
            card.age_secs
        ),
        ("say hello", "", engine.served_model.as_str(), 120),
        "its first words, no folder drawn (every card is of the folder the header names), the model it ran on, and how \
         long ago"
    );
    assert!(
        card.tokens.is_some(),
        "a counted path has its size: {card:?}"
    );

    // The card's price is the resume card's after Enter, and backed by a floor while the engine holds what the
    // journal says.
    let tree = asked_view.tree();
    let tip = tree.head(asked_view.active()).unwrap();
    let held = price(tree, tip, &Cached::last_sent(tree, &engine), &facts).unwrap();
    assert!(
        matches!(held, Price::Floor { .. }),
        "the reuse fact backs a floor: {held:?}"
    );
    let resumed = resume_card(
        &asked_view,
        &prices(tree, &Cached::last_sent(tree, &engine), &facts),
    );
    let UiEvent::Resumed {
        will_reread,
        seconds,
        ..
    } = resumed
    else {
        panic!("a resume card: {resumed:?}");
    };
    assert_eq!(
        (card.price.reread, card.price.seconds),
        (will_reread, seconds),
        "the list's price is the resume card's"
    );

    // Once the chat has sent the engine the other session's request, the floor is gone: all of the prompt, a bound
    // still, and the session whose request it was keeps its own.
    let after = listing(read().await, Some(empty.id()), &work, &engine, &facts, now);
    assert_eq!(
        after.cards[0].price,
        ui_price(&elsewhere(held)),
        "another session's request was sent last"
    );
    assert!(
        after.cards[0].price.reread > card.price.reread,
        "the whole prompt is more than the floor leaves: {:?} against {:?}",
        after.cards[0].price,
        card.price
    );
    let own = listing(read().await, Some(asked.id()), &work, &engine, &facts, now);
    assert_eq!(
        own.cards[0].price, card.price,
        "its own request sent last, a session keeps its floor"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_offers_only_this_folder_s_sessions_and_counts_the_others_by_kind() {
    let dir = Dir::new("listing-folders");
    fs::create_dir_all(dir.0.join("other")).unwrap();
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::text("A."),
            Reply::text("B."),
            Reply::text("C."),
            Reply::text("D."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, _store, engine) = harness(&dir.0, &fake, Some("live-append:1")).await;
    let here = WorkFolder::new([dir.0.join("work")]).unwrap();
    let there = WorkFolder::new([dir.0.join("other")]).unwrap();
    // (the session's folder, what it was asked): two sessions here, one in another folder, and one that records none;
    // a session of another folder that asked nothing is no session to count.
    let mut made = Vec::new();
    for (spec, words) in [
        (SessionSpec::new().work(here.clone()), "ask here"),
        (SessionSpec::new().work(there.clone()), "ask there"),
        (SessionSpec::new(), "ask nowhere"),
        (SessionSpec::new().work(here.clone()), "ask here again"),
    ] {
        let session = harness.new_session(spec).await.unwrap();
        session
            .prompt(UserInput::typed(words), CancellationToken::new())
            .await
            .unwrap();
        made.push(session.id());
    }
    let unasked = harness
        .new_session(SessionSpec::new().work(there.clone()))
        .await
        .unwrap()
        .id();
    let facts = harness.facts(&engine).await.unwrap();
    let everyone: Vec<SessionId> = made.iter().copied().chain([unasked]).collect();
    let read = || async {
        let mut read = Vec::new();
        for id in &everyone {
            read.push((*id, harness.view_session(id).await));
        }
        read
    };
    let now = u64::MAX / 4;
    let list = listing(read().await, None, &here, &engine, &facts, now);
    let mut offered = sessions_of(&list);
    offered.sort();
    let mut mine = vec![made[0], made[3]];
    mine.sort();
    assert_eq!(
        offered, mine,
        "only the sessions started in the folder the chat works in are offered"
    );
    let mut titles: Vec<&str> = list.cards.iter().map(|card| card.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(
        titles,
        ["ask here", "ask here again"],
        "a card for each of them, and for no other"
    );
    assert_eq!(
        list.left_out,
        LeftOut {
            other_folders: 1,
            unrecorded: 1
        },
        "the other folder's session and the one with no folder are counted, each by its kind"
    );
    // From the other folder the same journals give that folder's one session, and the two of this folder are the others.
    let from_there = listing(read().await, None, &there, &engine, &facts, now);
    assert_eq!(
        (sessions_of(&from_there).as_slice(), from_there.left_out),
        (
            [made[1]].as_slice(),
            LeftOut {
                other_folders: 2,
                unrecorded: 1
            }
        ),
        "the list belongs to the folder it is opened from"
    );
}
