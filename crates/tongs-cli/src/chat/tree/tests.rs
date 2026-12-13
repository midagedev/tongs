//! The overlay's tree, a switch's replay, and the resume card, read from real sessions: two turns run through the
//! harness against the fake server (no tools), with and without a reuse fact.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine};
use tongs_core::entry::{EntryBody, HeadName};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::ids::RandomIds;
use tongs_core::outcome::Reused;
use tongs_core::run::{Harness, HarnessConfig, Session, SessionSpec, UserInput};
use tongs_core::store::{DirStore, Holder};
use tongs_fake::{FakeServer, Profile, Reply};
use tongs_tui::{Held, Msg, Price, Tokens, UiEvent};

mod images;
mod notes;
mod speeds;

use super::{
    Moved, Target, elsewhere, held_by_price, live_refreshed, refreshed, reopened_held, resume_card,
    shown,
};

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
    let (session, fake) = no_turns(dir, reuse, more).await;
    for text in ["one", "two"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }
    (session, fake)
}

/// A session just made, against the same fake: the header and nothing else.
async fn no_turns(dir: &Dir, reuse: Option<&str>, more: &[&str]) -> (Session, FakeServer) {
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
    let store = Arc::new(DirStore::new(dir.0.join("sessions"), Holder::fixed(1)));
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
async fn the_overlay_lists_a_node_a_turn_and_what_each_does() {
    let dir = Dir::new("priced");
    let (session, _fake) = two_turns(&dir, Some("live-append:1"), &[]).await;
    let view = session.tree().await.unwrap();
    let prices = session.prices().await.unwrap();
    let shown = shown(&view, &prices);
    let listed = labels(&shown);
    let names: Vec<&str> = listed
        .iter()
        .skip(1)
        .map(|(_, _, label)| label.as_str())
        .collect();
    assert_eq!(
        names,
        ["one", "two"],
        "after the root, one node a turn, named by its message: {listed:?}"
    );
    let [root, one, two] = shown.snapshot.nodes.as_slice() else {
        panic!("the root and two turns: {listed:?}");
    };
    assert_eq!(
        (root.parent, one.parent, two.parent),
        (None, Some(root.id), Some(one.id)),
        "each turn hangs off the one before it"
    );
    assert_eq!(
        (root.turn, one.turn, two.turn),
        (0, 1, 2),
        "the root is turn 0"
    );
    assert_eq!(
        shown.snapshot.active, two.id,
        "the conversation is at the last turn"
    );
    assert_eq!(
        (
            root.prompt.as_deref(),
            one.prompt.as_deref(),
            two.prompt.as_deref()
        ),
        (None, Some("one"), Some("two")),
        "a turn's prompt is its message whole; the root has none"
    );
    assert!(
        one.tokens.is_some() && two.tokens > one.tokens,
        "a turn's tokens are the engine's counts of its path: {one:?} {two:?}"
    );
    assert!(
        one.price.reread.is_some(),
        "with the reuse fact, an answer's move is priced: {one:?}"
    );
    assert_eq!(
        root.price,
        Price::default(),
        "the root's list was never sent on its own, so no count prices it: unknown, and listed"
    );
    let first = &shown.choices[&one.id];
    assert!(
        matches!(first.target, Target::Branch(_)),
        "a turn no head names is branched at"
    );
    assert!(first.edit.is_some(), "a turn's message can be edited");
    assert!(
        matches!(first.retry, Some((_, 0))),
        "an answer can be retried; the new answer is a turn beside it, after the turn before it: {first:?}"
    );
    assert!(
        matches!(&shown.choices[&two.id].target, Target::Switch(head) if head.as_str() == "main"),
        "the head that names a node is switched to"
    );
    let start = &shown.choices[&root.id];
    assert_eq!(
        (start.edit, start.retry),
        (None, None),
        "the root has no message to edit and no answer to retry"
    );
    assert_eq!(shown.unused, Some(HeadName::new("b1").unwrap()));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_reuse_fact_every_node_is_listed_with_its_price_unknown() {
    let dir = Dir::new("unpriced");
    let (session, _fake) = two_turns(&dir, None, &[]).await;
    let view = session.tree().await.unwrap();
    let prices = session.prices().await.unwrap();
    let shown = shown(&view, &prices);
    assert_eq!(
        labels(&shown)
            .into_iter()
            .skip(1)
            .map(|(_, _, label)| label)
            .collect::<Vec<_>>(),
        ["one", "two"],
        "an unknown price leaves no node out"
    );
    assert!(
        shown
            .snapshot
            .nodes
            .iter()
            .all(|node| node.price == Price::default()),
        "every price is unknown, never a number: {:?}",
        shown.snapshot.nodes
    );
    assert_eq!(shown.choices.len(), 3, "and every node can still be chosen");
    assert_eq!(
        resume_card(&view, &prices),
        UiEvent::Resumed {
            turns: 2,
            warm: None,
            will_reread: None,
            seconds: None
        },
        "the card says the engine's state is unknown"
    );
}

#[test]
fn a_price_with_no_floor_is_the_whole_prompt_at_most_and_one_not_known_is_unknown() {
    use tongs_core::run::Price as CorePrice;
    use tongs_core::units::Tokens as CoreTokens;
    assert_eq!(
        super::ui_price(&CorePrice::NoFloor {
            prompt: CoreTokens::new(40),
            time: None,
        }),
        // 2026-12-11: the price also says what the engine keeps, and with no floor that is nothing (the same
        // zero `kept` gives the resume card).
        Price {
            reread: Some(tongs_tui::Tokens(40)),
            kept: Some(tongs_tui::Tokens(0)),
            seconds: None,
        },
        "no floor: the whole prompt, at most, and nothing kept"
    );
    assert_eq!(
        super::ui_price(&CorePrice::NotReported),
        Price::default(),
        "not reported: unknown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_replays_the_path_it_went_to_past_the_parting_and_a_branch_back_replays_nothing() {
    let dir = Dir::new("moves");
    let (session, _fake) = two_turns(&dir, Some("live-append:1"), &["Other second."]).await;
    let view = session.tree().await.unwrap();
    let first_answer = view
        .nodes()
        .iter()
        .find(|node| node.label == "First.")
        .unwrap()
        .id;
    let main_tip = view.tree().head(view.active());
    let b1 = HeadName::new("b1").unwrap();
    session.branch(first_answer, b1.clone()).await.unwrap();
    let view = session.tree().await.unwrap();
    let prices = session.prices().await.unwrap();
    let price = session.price(first_answer).await.unwrap().unwrap();
    let branched = refreshed(
        &view,
        &prices,
        Some(&Moved::Branched {
            price,
            from: main_tip,
        }),
        false,
    );
    assert!(
        branched
            .replay
            .is_some_and(|replay| replay.messages.is_empty()),
        "a branch back along the path on screen is the old path cut short: nothing to replay"
    );
    assert_eq!(
        branched.tip,
        Some(first_answer),
        "the next move starts from the branch's tip"
    );
    session
        .prompt(UserInput::typed("two again"), CancellationToken::new())
        .await
        .unwrap();
    let main = HeadName::new("main").unwrap();
    session.switch(&main).await.unwrap();
    let view = session.tree().await.unwrap();
    let prices = session.prices().await.unwrap();
    let switched = refreshed(
        &view,
        &prices,
        Some(&Moved::Switched {
            from: b1.clone(),
            head: main,
        }),
        true,
    );
    let replay = switched.replay.unwrap();
    let sent: Vec<&str> = replay
        .messages
        .iter()
        .filter_map(|message| {
            if let Msg::Event(UiEvent::UserMessage { text }) = message {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(sent, ["two"], "main's turn past the parting is replayed");

    // A branch onto the other path, at b1's answer, from main's tip: b1's turn past the parting is replayed.
    let b1_tip = view.tree().head(&b1).unwrap();
    let from = view.tree().head(view.active());
    session
        .branch(b1_tip, HeadName::new("b2").unwrap())
        .await
        .unwrap();
    let view = session.tree().await.unwrap();
    let prices = session.prices().await.unwrap();
    let price = session.price(b1_tip).await.unwrap().unwrap();
    let across = refreshed(
        &view,
        &prices,
        Some(&Moved::Branched { price, from }),
        false,
    );
    let across: Vec<String> = across
        .replay
        .unwrap()
        .messages
        .into_iter()
        .filter_map(|message| {
            if let Msg::Event(UiEvent::UserMessage { text }) = message {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        across,
        ["two again"],
        "a branch onto another path replays it past the parting"
    );
    assert!(
        matches!(switched.card, Some(UiEvent::Resumed { turns: 2, .. })),
        "the card counts main's turns: {:?}",
        switched.card
    );
    assert_eq!(
        switched.title, "one",
        "the session is named by its first message"
    );
    assert!(
        switched.used.is_some(),
        "the active path's tokens are counted"
    );
}

#[test]
fn a_price_once_the_engine_holds_another_session_s_request_is_the_whole_prompt_with_no_time() {
    use tongs_core::run::Price as CorePrice;
    use tongs_core::units::{Millis, Tokens as CoreTokens};
    let floor = CorePrice::Floor {
        prompt: CoreTokens::new(40),
        floor: CoreTokens::new(30),
        reread: CoreTokens::new(10),
        time: Some(Millis::new(500)),
    };
    assert_eq!(
        elsewhere(floor),
        CorePrice::NoFloor {
            prompt: CoreTokens::new(40),
            time: None
        },
        "the floor goes, and the time it was the re-read of goes with it"
    );
    for kept in [
        CorePrice::NoFloor {
            prompt: CoreTokens::new(40),
            time: Some(Millis::new(900)),
        },
        CorePrice::NotReported,
    ] {
        assert_eq!(elsewhere(kept), kept, "a price with no floor stays");
    }
}

#[test]
fn the_tongs_hold_warm_where_the_engine_keeps_the_session_and_nothing_known_is_unknown() {
    use tongs_core::run::Price as CorePrice;
    use tongs_core::units::Tokens as CoreTokens;
    let floor = |floor, reread| CorePrice::Floor {
        prompt: CoreTokens::new(36),
        floor: CoreTokens::new(floor),
        reread: CoreTokens::new(reread),
        time: None,
    };
    // Written before the run: the floor covering the whole prompt leaves nothing to read (warm) while the engine still
    // holds the session; once it holds another's request the floor is gone and all of the prompt is read (cold); no count
    // is no fact (unknown), whoever holds the engine.
    // RE-PIN 2026-12-11: a tail above the floor is warm too, with the tail named by the card: the engine
    // keeps 26 of the 36 tokens, and "cold" was said only of nothing kept. FAIL-first: this row read Cold before the fix.
    for (what, price, engine_holds, expected) in [
        ("whole prompt cached", Some(floor(36, 0)), true, Held::Warm),
        (
            "same, another's request in",
            Some(floor(36, 0)),
            false,
            Held::Cold,
        ),
        ("a tail to read", Some(floor(26, 10)), true, Held::Warm),
        ("a tail, nothing kept", Some(floor(0, 36)), true, Held::Cold),
        (
            "not reported",
            Some(CorePrice::NotReported),
            true,
            Held::Unknown,
        ),
        (
            "not reported, elsewhere",
            Some(CorePrice::NotReported),
            false,
            Held::Unknown,
        ),
        ("no price", None, true, Held::Unknown),
    ] {
        assert_eq!(held_by_price(price, engine_holds), expected, "{what}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_opening_picture_holds_what_the_resume_card_says_of_the_engine() {
    // Measured on the slot fake at the start of this round: the tip of a two-turn session re-reads its answer, so with
    // the reuse fact the card's price is a count above zero; with no reuse fact the core reports no count (unknown).
    // Another session's request in the engine takes the floor away: cold, and still unknown.
    // RE-PIN 2026-12-11: the held tail is warm, not cold. The engine keeps the session (the floor is above
    // zero) and re-reads a tail the slack and the answer's own tokens make non-zero; "warm" was only ever true of zero,
    // which a live-append:SLACK server (SLACK 1 or more) never gives. Derived: the floor is min(cached, prompt - slack),
    // above zero whenever the last request cached anything. FAIL-first: the first row read Cold before the fix.
    for (name, reuse, engine_holds, expected) in [
        ("held-tail", Some("live-append:1"), true, Held::Warm),
        (
            "held-tail-elsewhere",
            Some("live-append:1"),
            false,
            Held::Cold,
        ),
        ("held-unknown", None, true, Held::Unknown),
        ("held-unknown-elsewhere", None, false, Held::Unknown),
    ] {
        let dir = Dir::new(name);
        let (session, _fake) = two_turns(&dir, reuse, &[]).await;
        let view = session.tree().await.unwrap();
        let mut prices = session.prices().await.unwrap();
        // The refresh's own rule for a session the engine no longer holds.
        if !engine_holds {
            for (_, price) in &mut prices {
                *price = elsewhere(*price);
            }
        }
        let UiEvent::Resumed {
            warm,
            will_reread,
            seconds,
            ..
        } = resume_card(&view, &prices)
        else {
            panic!("the resume card is a Resumed event");
        };
        assert_eq!(
            Held::of(Price {
                reread: will_reread,
                kept: warm,
                seconds
            }),
            expected,
            "{name}: the card's own price reads as the value pinned"
        );
        assert_eq!(
            reopened_held(&session, engine_holds).await.unwrap(),
            expected,
            "{name}: the picture holds the value pinned, and so what the card says"
        );
    }
    let dir = Dir::new("held-none");
    let (session, _fake) = two_turns(&dir, None, &[]).await;
    assert_eq!(
        reopened_held(&session, true).await.unwrap(),
        Held::Unknown,
        "a session that holds turns, with no fact of the engine's state, claims no heat"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_session_of_no_turns_has_a_picture_and_a_card_that_read_one_price() {
    // Review F8 of the clock round (2026-12-10, tongs71): `reopened_held` answers `Held::Empty` for a session whose
    // active head names no entry, and the card would then say "unknown" beside it. That session cannot be reopened:
    // the core's tree starts with `main` at its header and a head entry only moves a head, so the active head always
    // names an entry. What can be reopened is the nearest session, one of no turns (a chat quit before its first
    // message), and for it the picture and the card read the one price of its header.
    for (name, reuse, engine_holds) in [
        ("none-held", Some("live-append:1"), true),
        ("none-elsewhere", Some("live-append:1"), false),
        ("none-no-fact", None, true),
    ] {
        let dir = Dir::new(name);
        let (session, _fake) = no_turns(&dir, reuse, &[]).await;
        let view = session.tree().await.unwrap();
        assert!(
            view.tree().head(view.active()).is_some(),
            "{name}: a session's active head names an entry from its first line"
        );
        let mut prices = session.prices().await.unwrap();
        if !engine_holds {
            for (_, price) in &mut prices {
                *price = elsewhere(*price);
            }
        }
        let UiEvent::Resumed {
            turns,
            warm,
            will_reread,
            seconds,
            ..
        } = resume_card(&view, &prices)
        else {
            panic!("the resume card is a Resumed event");
        };
        assert_eq!(turns, 0, "{name}: it holds no turns");
        assert_eq!(
            reopened_held(&session, engine_holds).await.unwrap(),
            Held::of(Price {
                reread: will_reread,
                kept: warm,
                seconds
            }),
            "{name}: the picture holds what the card's price says, with no turns as with two"
        );
    }
}

/// The prompt and the completion the engine counted for the last answer on the view's active path.
fn last_counts(view: &tongs_core::tree::TreeView) -> (u64, u64) {
    let path = view.tree().path();
    let answer = path
        .iter()
        .rev()
        .find_map(|entry| {
            if let EntryBody::Assistant(answer) = &entry.body {
                Some(answer)
            } else {
                None
            }
        })
        .expect("the path has an answer");
    let Reused::Reported { prompt, .. } = answer.usage.reused else {
        panic!("the fake reports its counts");
    };
    (
        prompt.get(),
        answer
            .usage
            .completion
            .map_or(0, tongs_core::units::Tokens::get),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_context_in_use_is_the_last_requests_prompt_alone_and_nothing_after_a_compaction_until_one_reports()
 {
    let dir = Dir::new("meter");
    let (session, _fake) = two_turns(
        &dir,
        Some("live-append:1"),
        &[
            // 2026-12-13: a summary needs 40+ characters other than white space (design §8); this was "The summary."
            // and went red with SummaryShort. Red lines: `SUMMARY` in tongs-core `tests/run_api/compaction.rs`.
            "The summary of the talk: two turns were answered and nothing is open.",
            "Third.",
        ],
    )
    .await;
    let view = session.tree().await.unwrap();
    let (prompt, completion) = last_counts(&view);
    assert!(
        completion > 0,
        "the test needs an answer with a completion, or it cannot tell the prompt from the sum"
    );
    let shown = refreshed(&view, &session.prices().await.unwrap(), None, false);
    assert_eq!(
        shown.used,
        Some(Tokens(prompt)),
        "the prompt of the last request as the engine counted it, not the prompt and the completion ({})",
        prompt + completion
    );
    session
        .compact(None, CancellationToken::new())
        .await
        .unwrap();
    let view = session.tree().await.unwrap();
    assert_eq!(
        refreshed(&view, &session.prices().await.unwrap(), None, false).used,
        None,
        "right after a compaction what is sent is the summary and the kept turn: no request has counted it"
    );
    session
        .prompt(UserInput::typed("three"), CancellationToken::new())
        .await
        .unwrap();
    let view = session.tree().await.unwrap();
    let (prompt, _) = last_counts(&view);
    assert_eq!(
        refreshed(&view, &session.prices().await.unwrap(), None, false).used,
        Some(Tokens(prompt)),
        "the next request's own count, which is of the compacted history"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_from_before_the_compaction_has_its_own_count_and_the_compacted_one_has_none() {
    let dir = Dir::new("meter-branch");
    let (session, _fake) = two_turns(
        &dir,
        Some("live-append:1"),
        &["The summary of the talk: two turns were answered and nothing is open."],
    )
    .await;
    session
        .compact(None, CancellationToken::new())
        .await
        .unwrap();
    let view = session.tree().await.unwrap();
    let first_answer = view
        .nodes()
        .iter()
        .find(|node| node.label == "First.")
        .unwrap()
        .id;
    session
        .branch(first_answer, HeadName::new("before").unwrap())
        .await
        .unwrap();
    let view = session.tree().await.unwrap();
    let (prompt, _) = last_counts(&view);
    assert_eq!(
        refreshed(&view, &session.prices().await.unwrap(), None, false).used,
        Some(Tokens(prompt)),
        "a branch cut before the compaction sends its own whole history, which the first request counted"
    );
    session
        .switch(&HeadName::new("main").unwrap())
        .await
        .unwrap();
    let view = session.tree().await.unwrap();
    assert_eq!(
        refreshed(&view, &session.prices().await.unwrap(), None, false).used,
        None,
        "and the compacted branch has none until a request counts it"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn live_refreshed_on_shed_session_matches_live_node_ids_and_stays_bounded() {
    let dir = Dir::new("live-shed");
    let (session, _fake) = two_turns(
        &dir,
        Some("live-append:1"),
        &[
            "Summary of turn one: answered first prompt cleanly and moved on to turn two.",
            "Third.",
            "Fourth.",
        ],
    )
    .await;
    session
        .compact(None, CancellationToken::new())
        .await
        .unwrap();
    for text in ["three", "four"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }

    let snap = session.snapshot().unwrap();
    assert!(
        !snap.is_hydrated(),
        "compacted session sheds pre-cut entries"
    );
    let live = live_refreshed(&snap);
    let view = session.tree().await.unwrap();
    let prices = session.prices().await.unwrap();
    let full = refreshed(&view, &prices, None, false);

    assert!(live.shed, "live_refreshed marks the tree as shed");
    assert!(!full.shed, "full refreshed tree is hydrated");
    assert!(
        live.speeds.is_none(),
        "live_refreshed does not rebuild the full speed ledger"
    );
    assert!(full.speeds.is_some());
    assert!(
        live.shown.snapshot.nodes.len() < full.shown.snapshot.nodes.len(),
        "live_refreshed stays bounded to the live window ({} < {})",
        live.shown.snapshot.nodes.len(),
        full.shown.snapshot.nodes.len()
    );
    assert_eq!(
        live.shown.snapshot.active, full.shown.snapshot.active,
        "active NodeId matches full tree for breadcrumb continuity"
    );
    assert_eq!(live.tip, full.tip);
    assert_eq!(live.used, full.used);
    assert_eq!(live.title, full.title);

    for live_node in &live.shown.snapshot.nodes {
        let full_node = full
            .shown
            .snapshot
            .nodes
            .iter()
            .find(|n| n.id == live_node.id)
            .unwrap_or_else(|| {
                panic!(
                    "live node {:?} ({}) missing from full tree",
                    live_node.id, live_node.label
                )
            });
        assert_eq!(live_node.turn, full_node.turn);
        assert!(
            live_node.label == full_node.label
                || (live_node.label == "compaction" && full_node.label.starts_with("compaction")),
            "live label {:?} must match full label {:?}",
            live_node.label,
            full_node.label
        );
    }
}
