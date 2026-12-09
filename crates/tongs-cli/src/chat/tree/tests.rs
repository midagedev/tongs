//! The overlay's tree, the move's rule and replay, and the resume card, read from real sessions: two turns run
//! through the harness against the fake server (no tools), with and without a reuse fact.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine};
use tongs_core::entry::HeadName;
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::ids::RandomIds;
use tongs_core::run::{Harness, HarnessConfig, Session, SessionSpec, UserInput};
use tongs_core::store::DirStore;
use tongs_fake::{FakeServer, Profile, Reply};
use tongs_tui::{Msg, NodeId, UiEvent};

use super::{Moved, Target, drawn, refreshed, resume_card, shown};

/// A directory of its own under the system's temporary one, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tongs-tree-{name}-{}", std::process::id()));
        // R4 reason: a directory left by an earlier run of this test is replaced.
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // R4 reason: a leftover directory in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}

/// A session of two turns ("one" → "First.", "two" → "Second.") against a slot-model fake that answers `more` after
/// them; `reuse` is the reuse fact the harness is given.
async fn two_turns(dir: &Dir, reuse: Option<&str>, more: &[&str]) -> (Session, FakeServer) {
    let replies = ["First.", "Second."]
        .iter()
        .chain(more)
        .map(|text| Reply::text(*text));
    let fake = FakeServer::builder(Profile::Slot)
        .replies(replies)
        .start()
        .await
        .unwrap();
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url()).unwrap()))
        .await
        .unwrap();
    let id = engine.id().clone();
    let store = Arc::new(DirStore::new(dir.0.join("sessions")));
    let harness = Harness::new(
        HarnessConfig::new(Arc::clone(&store) as _, Arc::new(RandomIds::new().unwrap()))
            .engine(Arc::new(engine))
            .facts(
                id,
                EngineFacts::from_flags(reuse, Some(Tenancy::Exclusive)).unwrap(),
            ),
    )
    .unwrap();
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    for text in ["one", "two"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }
    (session, fake)
}

fn labels(shown: &super::Shown) -> Vec<(u64, Option<u64>, String)> {
    shown
        .snapshot
        .nodes
        .iter()
        .map(|node| (node.id.0, node.parent.map(|p| p.0), node.label.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_overlay_lists_the_priced_places_and_what_each_does() {
    let dir = Dir::new("priced");
    let (session, _fake) = two_turns(&dir, Some("live-append:1"), &[]).await;
    let view = session.tree().unwrap();
    let prices = session.prices().unwrap();
    let shown = shown(&view, &prices);
    let listed = labels(&shown);
    let names: Vec<&str> = listed.iter().map(|(_, _, label)| label.as_str()).collect();
    // The root's list was never sent on its own, so no count prices it (not_reported); the first message's edit
    // point is the root, so it is left out with it.
    assert_eq!(
        names,
        ["First.", "you: two", "Second."],
        "the priced places, in journal order: {listed:?}"
    );
    let first = listed.first().unwrap();
    assert_eq!(
        first.1, None,
        "a node whose ancestors are left out is a root"
    );
    assert!(
        listed.iter().skip(1).all(|(_, parent, _)| parent.is_some()),
        "every other node hangs off a listed one: {listed:?}"
    );
    let active = shown.snapshot.active;
    assert_eq!(
        shown.snapshot.nodes.last().map(|node| node.id),
        Some(active),
        "the last answer is where the conversation is"
    );
    assert!(
        !shown.choices.contains_key(&active),
        "choosing the active node does nothing"
    );
    let two = &shown.snapshot.nodes[1];
    assert!(
        matches!(&shown.choices[&two.id].target, Target::Edit { text, .. } if text == "two"),
        "a user message is edited, its text in the editor"
    );
    let first_answer = &shown.choices[&NodeId(first.0)];
    assert!(
        matches!(first_answer.target, Target::Branch(_)),
        "an answer no head names is branched at"
    );
    assert!(first_answer.retry.is_some(), "an answer can be retried");
    assert!(
        shown.snapshot.nodes.iter().all(|node| node.turn > 0),
        "turns are counted from 1"
    );
    assert_eq!(shown.unused, Some(HeadName::new("b1").unwrap()));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_reuse_fact_only_the_active_node_is_listed() {
    let dir = Dir::new("unpriced");
    let (session, _fake) = two_turns(&dir, None, &[]).await;
    let view = session.tree().unwrap();
    let prices = session.prices().unwrap();
    let shown = shown(&view, &prices);
    assert_eq!(
        labels(&shown)
            .into_iter()
            .map(|(_, _, label)| label)
            .collect::<Vec<_>>(),
        ["Second."],
        "no price is known, so no move is offered; the active node is shown as here"
    );
    assert!(shown.choices.is_empty(), "nothing to choose");
    assert!(
        resume_card(&view, &prices).is_none(),
        "no card with an unknown price"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_draws_a_rule_at_its_turn_and_a_switch_replays_the_other_path() {
    let dir = Dir::new("moves");
    let (session, _fake) = two_turns(&dir, Some("live-append:1"), &["Other second."]).await;
    let view = session.tree().unwrap();
    let first_answer = view
        .nodes()
        .iter()
        .find(|node| node.label == "First.")
        .unwrap()
        .id;
    let b1 = HeadName::new("b1").unwrap();
    session.branch(first_answer, b1.clone()).await.unwrap();
    let view = session.tree().unwrap();
    let price = session.price(first_answer).unwrap().unwrap();
    let branched = drawn(
        &view,
        &Moved::Branched {
            at: first_answer,
            price,
        },
    );
    assert_eq!(
        branched.rule,
        Some(UiEvent::Forked {
            from_turn: 1,
            kept_tokens: super::kept(&price).unwrap(),
        }),
        "the rule names the turn the branch starts after"
    );
    assert!(
        branched.replay.messages.is_empty(),
        "a branch's path is the old one cut short: nothing to replay"
    );
    session
        .prompt(UserInput::typed("two again"), CancellationToken::new())
        .await
        .unwrap();
    let main = HeadName::new("main").unwrap();
    session.switch(&main).await.unwrap();
    let view = session.tree().unwrap();
    let prices = session.prices().unwrap();
    let tip = view.tree().head(&main).unwrap();
    let price = prices
        .iter()
        .find_map(|(id, price)| (*id == tip).then_some(*price))
        .unwrap();
    let switched = drawn(
        &view,
        &Moved::Switched {
            from: b1,
            head: main,
            price,
        },
    );
    assert!(
        matches!(switched.rule, Some(UiEvent::Forked { from_turn: 1, .. })),
        "the paths part after turn 1: {:?}",
        switched.rule
    );
    let pasted: Vec<&str> = switched
        .replay
        .messages
        .iter()
        .filter_map(|message| {
            if let Msg::Paste { text } = message {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(pasted, ["two"], "main's turn past the parting is replayed");
    let card = refreshed(&view, &prices, None, true).card;
    assert!(
        matches!(card, Some(UiEvent::Resumed { turns: 2, .. })),
        "the card counts main's turns: {card:?}"
    );
}
