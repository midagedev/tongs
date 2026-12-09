#![cfg(test)]
//! The tree through the run API (design §3.3, §6.1): a retry and an edit branch, a switch goes back, a run goes on
//! from the head now active; the refusals; busy; a head move dropped while it writes; the view of an open session.

use std::pin::pin;
use std::task::{Context, Waker};

use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, HeadName, Kind};
use tongs_core::events::Event;
use tongs_core::ids::EntryId;
use tongs_core::outcome::Verdict;
use tongs_core::run::{Price, SessionError, SessionSpec, UserInput};
use tongs_core::store::Durability;
use tongs_core::units::{Bytes, Tokens};

use super::support::{Step, Tearing, drain, kinds, rig, within};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

fn head(name: &str) -> HeadName {
    HeadName::new(name).unwrap()
}

#[tokio::test]
async fn a_retry_branches_at_the_question_and_sends_the_same_list_again() {
    let rig = rig()
        .reuse("live-append:1", tongs_core::facts::Tenancy::Exclusive)
        .build(vec![
            Step::reply(&["First."]).usage(30, 0),
            Step::reply(&["Second."]).usage(30, 29),
        ]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    session.prompt(typed("q1"), token()).await.unwrap();
    let mut events = session.events();
    drain(&mut events);

    let view = session.tree().unwrap();
    let answer = view
        .nodes()
        .iter()
        .find(|node| node.kind == Kind::Assistant)
        .unwrap()
        .id;
    let question = view.tree().retry_point(answer).unwrap();
    assert_eq!(
        view.node(question).unwrap().kind,
        Kind::User,
        "a retry branches at the entry the answer's request ended at"
    );
    // The list [system, q1] is the first request's whole list: its prompt is known, and live-append:1 keeps all but
    // the last token of it.
    let expected = Price::Floor {
        prompt: Tokens::new(30),
        floor: Tokens::new(29),
        reread: Tokens::new(1),
        time: None,
    };
    assert_eq!(
        session.price(question).unwrap(),
        Some(expected),
        "a retry re-reads at most the slack: its list is a request the engine answered and still holds"
    );

    let name = view.tree().unused_head().unwrap();
    assert_eq!(name.as_str(), "b1", "the first free name is b1");
    session.branch(question, name.clone()).await.unwrap();
    let branched = drain(&mut events);
    let [
        Event::Branched {
            head: made,
            at,
            price,
            ..
        },
    ] = branched.as_slice()
    else {
        panic!("one Branched event, not {branched:?}");
    };
    assert_eq!(
        (made, *at, *price),
        (&name, question, expected),
        "the event names the head, where it starts and the price of its next request"
    );

    session.resume_run(token()).await.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        seen[1].digest, seen[0].digest,
        "the retry sends the first request's list again, byte for byte"
    );
    let view = session.tree().unwrap();
    let heads: Vec<(&str, bool)> = view
        .heads()
        .iter()
        .map(|head| (head.name.as_str(), head.active))
        .collect();
    assert_eq!(
        heads,
        [("b1", true), ("main", false)],
        "the branch is active; main stays at the first answer"
    );
    let retried = view.node(view.tree().head(&name).unwrap()).unwrap();
    assert_eq!(
        (retried.kind, retried.parent),
        (Kind::Assistant, Some(question)),
        "the new answer hangs off the question"
    );
    assert_eq!(
        retried.verdict,
        Some(Verdict::Met {
            floor: Tokens::new(29),
            cached: Tokens::new(29)
        }),
        "the turn that paid the price meets the floor the price named"
    );
    assert_eq!(
        view.node(question).unwrap().children,
        2,
        "the question now has two answers"
    );
}

#[tokio::test]
async fn an_edit_branches_before_the_prompt_and_a_switch_goes_back_to_main() {
    let rig = rig()
        .reuse("live-append:1", tongs_core::facts::Tenancy::Exclusive)
        .build(vec![
            Step::reply(&["A1."]).usage(30, 0),
            Step::reply(&["A2."]).usage(50, 30),
            Step::reply(&["A2 again."]).usage(48, 30),
            Step::reply(&["A3."]).usage(70, 50),
        ]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    session.prompt(typed("q1"), token()).await.unwrap();
    session.prompt(typed("q2"), token()).await.unwrap();
    let view = session.tree().unwrap();
    let main_tip = view.tree().head(&HeadName::main()).unwrap();
    let q2 = view.node(main_tip).unwrap().parent.unwrap();
    let a1 = view.tree().edit_point(q2).unwrap();
    assert_eq!(
        view.node(a1).unwrap().kind,
        Kind::Assistant,
        "an edit of q2 branches at the answer before it"
    );
    assert_eq!(
        session.price(a1).unwrap(),
        Some(Price::NotReported),
        "the engine reported no completion count for A1, so the list through it has no known size"
    );

    let mut events = session.events();
    session.branch(a1, head("edit")).await.unwrap();
    session.prompt(typed("q2, edited"), token()).await.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        (seen[2].messages, seen[2].last.contains("\"q2, edited\"")),
        (4, true),
        "the edited prompt takes q2's place: [system, q1, A1, q2']"
    );
    assert_ne!(
        seen[2].digest, seen[1].digest,
        "the edited list is not the old one"
    );

    session.switch(&HeadName::main()).await.unwrap();
    session.prompt(typed("q3"), token()).await.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        seen[3].messages, 6,
        "back on main the run goes on from A2: [system, q1, A1, q2, A2, q3]"
    );
    let events = drain(&mut events);
    let switched: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let Event::HeadSwitched { from, head, to, .. } = event {
                Some((from.clone(), head.clone(), *to))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        switched,
        [(head("edit"), HeadName::main(), main_tip)],
        "one HeadSwitched, from the edit back to main's answer"
    );

    // A switch to the active head writes nothing and says nothing.
    let before = rig.entries(session.id()).await.len();
    let mut quiet = session.events();
    drain(&mut quiet);
    session.switch(&HeadName::main()).await.unwrap();
    assert_eq!(
        rig.entries(session.id()).await.len(),
        before,
        "a switch to the active head appends no entry"
    );
    assert!(drain(&mut quiet).is_empty(), "and sends no event");
    let entries = rig.entries(session.id()).await;
    let heads = entries
        .iter()
        .filter(|entry| entry.kind() == Kind::Head)
        .count();
    assert_eq!(
        heads, 2,
        "the branch and the switch are one head entry each"
    );
}

#[tokio::test]
async fn a_head_move_that_breaks_a_rule_is_refused_by_name_and_writes_nothing() {
    let rig = rig().build(vec![
        Step::reply(&["Look."]).calls(&[("c1", "read"), ("c2", "read")]),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session
        .prompt(typed("Read two files."), token())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "assistant", "tool", "tool", "assistant"]
    );
    let (calls, first, last) = (entries[2].id, entries[3].id, entries[4].id);
    let written = entries.len();

    let refusals = [
        (
            session.branch(entries[1].id, HeadName::main()).await,
            "head_exists",
        ),
        (
            session
                .branch(EntryId::from_bytes([9; 16]), head("x"))
                .await,
            "unknown_entry",
        ),
        (session.branch(calls, head("x")).await, "not_a_branch_point"),
        (session.branch(first, head("x")).await, "not_a_branch_point"),
        (session.switch(&head("nowhere")).await, "unknown_head"),
    ];
    for (result, name) in refusals {
        let error = result.unwrap_err();
        assert!(
            error.to_string().starts_with(&format!("{name}: "))
                && error.to_string().contains(" — "),
            "refused as {name} with a next step, not `{error}`"
        );
    }
    assert!(
        matches!(
            session.branch(calls, head("x")).await,
            Err(SessionError::NotABranchPoint {
                kind: Kind::Assistant,
                ..
            })
        ),
        "an answer whose calls wait is no place to branch"
    );
    assert_eq!(
        rig.entries(session.id()).await.len(),
        written,
        "no refusal wrote anything"
    );
    session.branch(last, head("x")).await.unwrap();
    assert_eq!(
        session.tree().unwrap().active().as_str(),
        "x",
        "the tool entry answering the turn's last call is a branch point"
    );
}

#[tokio::test]
async fn a_head_move_while_a_run_is_on_is_busy() {
    let rig = rig().build(vec![Step::hang(&["The "])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let root = session.tree().unwrap().nodes()[0].id;
    let mut events = session.events();
    let cancel = token();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(typed("Describe the sea."), cancel).await }
    });
    within(async { while !matches!(events.next().await, Some(Event::TextDelta { .. })) {} }).await;

    let busy = |result: Result<(), SessionError>| matches!(result, Err(SessionError::Busy { .. }));
    assert!(
        busy(session.branch(root, head("x")).await),
        "branch is busy"
    );
    assert!(busy(session.switch(&head("x")).await), "switch is busy");
    assert!(
        matches!(session.tree(), Err(SessionError::Busy { .. })),
        "the tree is the run's while it runs"
    );
    assert!(
        rig.harness.view_session(&session.id()).await.is_ok(),
        "a view reads the journal meanwhile"
    );
    cancel.cancel();
    run.await.unwrap().unwrap();
    session.branch(root, head("x")).await.unwrap();
}

#[tokio::test]
async fn a_branch_dropped_while_its_head_entry_is_written_is_cut_and_the_next_call_goes_on() {
    let rig = rig()
        .store(Tearing::new())
        .build(vec![Step::reply(&["A."]), Step::reply(&["B."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.prompt(typed("q"), token()).await.unwrap();
    let question = rig.entries(session.id()).await[1].id;
    let before = rig.store.read(&session.id()).await.unwrap();

    // Poll until the first half of the head line is on the store, then drop: a torn line.
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut branch = pin!(session.branch(question, head("b")));
        let mut torn = false;
        for _ in 0..8 {
            assert!(
                branch.as_mut().poll(&mut cx).is_pending(),
                "the branch has not finished before its line is whole"
            );
            if rig.store.read(&session.id()).await.unwrap().len() > before.len() {
                torn = true;
                break;
            }
        }
        assert!(torn, "half the head line reached the store");
    }
    let mut events = session.events();
    drain(&mut events);
    session.switch(&HeadName::main()).await.unwrap();
    let repaired = drain(&mut events);
    assert!(
        matches!(repaired.as_slice(), [Event::JournalRepaired { cut, .. }] if *cut > Bytes::new(0)),
        "the next call cut the torn head line first, and main was still active: {repaired:?}"
    );
    assert_eq!(
        rig.store.read(&session.id()).await.unwrap(),
        before,
        "the journal is as it was before the branch"
    );
    session.branch(question, head("b")).await.unwrap();
    session.resume_run(token()).await.unwrap();
    let view = rig.harness.view_session(&session.id()).await.unwrap();
    assert_eq!(
        view.active().as_str(),
        "b",
        "the branch made again is active"
    );
    assert_eq!(view.card().heads, 2, "main and b");
}

#[tokio::test]
async fn a_viewer_reads_an_open_session_without_its_lock_and_counts_a_line_in_flight() {
    let rig = rig().build(vec![Step::reply(&["Hello."]).usage(12, 0)]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    session.prompt(typed("Hi\nthere"), token()).await.unwrap();
    rig.store
        .append(&session.id(), b"{\"v\":1,", Durability::Written)
        .await
        .unwrap();

    let view = rig.harness.view_session(&session.id()).await.unwrap();
    let card = view.card();
    assert_eq!(
        (card.title.as_str(), card.entries, card.heads, card.turns),
        ("Hi", 3, 1, 1),
        "the card: the first typed line, the whole entries, one head, one turn"
    );
    assert_eq!(
        card.pending,
        Bytes::new(7),
        "the line another client is writing is left out and counted"
    );
    assert_eq!(
        card.last_verdict,
        Some(Verdict::NoFloor),
        "no reuse fact: no floor"
    );
    assert!(!card.left_started, "no call was left started");
    let labels: Vec<(&str, u32, Option<Tokens>)> = view
        .nodes()
        .iter()
        .map(|node| (node.label.as_str(), node.turn, node.tokens))
        .collect();
    assert_eq!(
        labels,
        [
            ("start", 0, None),
            ("Hi", 1, Some(Tokens::new(12))),
            ("Hello.", 1, None),
        ],
        "labels are first lines; the question carries its request's prompt; the answer has no completion count"
    );

    let listed = rig.harness.sessions().await.unwrap();
    assert_eq!(listed.len(), 1, "one session in the store");
    assert_eq!(
        listed[0].card.as_ref().unwrap(),
        card,
        "the listing reads the same card"
    );
    assert!(
        matches!(
            rig.harness.open_session(&session.id()).await,
            Err(SessionError::Locked { .. })
        ),
        "the session stays locked to its client"
    );
    assert_eq!(
        rig.harness
            .view_session(&session.id())
            .await
            .unwrap()
            .tree()
            .entries()
            .len(),
        3,
        "a view never repairs: the line in flight is still there for its writer"
    );
    let EntryBody::Header(_) = &view.tree().entries()[0].body else {
        panic!("the root is the header");
    };
}
