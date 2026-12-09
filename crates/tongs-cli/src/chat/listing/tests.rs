//! The session list's cards, from real journals: two sessions run through the harness against the fake server under
//! a reuse fact, one never asked anything (not listed), and one that cannot be read.

use tongs_core::engine::CancellationToken;
use tongs_core::ids::SessionId;
use tongs_core::run::{Cached, Price, SessionSpec, UserInput, price, prices};
use tongs_fake::{FakeServer, Profile, Reply};
use tongs_tui::{SessionId as CardId, UiEvent};

use super::listing;
use crate::chat::tests::journals::{Dir, harness};
use crate::chat::tree::{elsewhere, resume_card, ui_price};

#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_newest_first_priced_as_each_resume_card_and_says_nothing_it_does_not_know() {
    let dir = Dir::new("listing");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("Hello.")])
        .start()
        .await
        .unwrap();
    let (harness, _store, engine) = harness(&dir.0, &fake, Some("live-append:1")).await;
    let asked = harness.new_session(SessionSpec::new()).await.unwrap();
    asked
        .prompt(UserInput::typed("say hello"), CancellationToken::new())
        .await
        .unwrap();
    let empty = harness.new_session(SessionSpec::new()).await.unwrap();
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

    let list = listing(read().await, None, &engine, &facts, now);
    assert_eq!(
        (list.ids.as_slice(), list.unreadable),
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
        "its first words, no folder made up (a journal holds none), the model it ran on, and how long ago"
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
    let after = listing(read().await, Some(empty.id()), &engine, &facts, now);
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
    let own = listing(read().await, Some(asked.id()), &engine, &facts, now);
    assert_eq!(
        own.cards[0].price, card.price,
        "its own request sent last, a session keeps its floor"
    );
}
