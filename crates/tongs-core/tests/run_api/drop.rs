#![cfg(test)]

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll, Waker};

use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, Kind, ToolResult};
use tongs_core::events::Event;
use tongs_core::run::{Session, SessionSpec, Stop, UserInput};
use tongs_core::store::{Durability, Store};
use tongs_core::units::Bytes;

use super::support::{Recording, Rig, Step, Tearing, drain, rig};

fn script() -> Vec<Step> {
    vec![
        Step::reply(&["Let me ", "look."]).calls(&[("c1", "read"), ("c2", "read")]),
        Step::reply(&["Done."]),
        Step::reply(&["After."]),
        Step::reply(&["After."]),
        Step::reply(&["After."]),
    ]
}

const POINTS: usize = 11;

#[derive(Default)]
struct Seen {
    cut: bool,
    not_run: bool,
    points: usize,
}

fn poll_then_drop(session: &Session, k: usize) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    let mut run = pin!(session.prompt(UserInput::typed("Fix it."), CancellationToken::new()));
    for _ in 0..k {
        if let Poll::Ready(result) = run.as_mut().poll(&mut cx) {
            result.unwrap();
            return true;
        }
    }
    false
}

fn repaired(events: &[Event], seen: &mut Seen) -> bool {
    let mut any = false;
    for event in events {
        if let Event::JournalRepaired { cut, calls, .. } = event {
            any = true;
            seen.cut |= *cut > Bytes::new(0);
            seen.not_run |= calls.iter().any(|call| call.result == ToolResult::NotRun);
        }
    }
    any
}

#[tokio::test]
async fn a_run_dropped_while_its_answer_streams_writes_nothing_and_resume_repeats_it() {
    let rig = rig().build(vec![
        Step::hang(&["The "]),
        Step::reply(&["The sea is wide."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut run = pin!(session.prompt(
            UserInput::typed("Describe the sea."),
            CancellationToken::new()
        ));
        for _ in 0..8 {
            assert!(run.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(rig.engine.live.load(Ordering::SeqCst), 1);
    }
    assert_eq!(rig.engine.live.load(Ordering::SeqCst), 0);
    assert_eq!(rig.engine.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(
        super::support::kinds(&rig.entries(session.id()).await),
        ["header", "user"]
    );

    let end = session.resume_run(CancellationToken::new()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    let seen = rig.engine.seen();
    assert_eq!(
        seen[1].digest, seen[0].digest,
        "resume sends the list again"
    );
    assert!(!repaired(&drain(&mut events), &mut Seen::default()));
}

#[tokio::test]
async fn a_run_that_writes_nothing_after_a_dropped_one_still_ends_with_the_journal_synced() {
    let store = Recording::new();
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .build(vec![Step::hang(&["The "])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut run = pin!(session.prompt(
            UserInput::typed("Describe the sea."),
            CancellationToken::new()
        ));
        for _ in 0..8 {
            assert!(run.as_mut().poll(&mut cx).is_pending());
        }
    }
    let dropped = store.appends();
    assert!(
        matches!(dropped.last(), Some(&(len, Durability::Written)) if len > 0),
        "the dropped run wrote its input and was dropped before its closing sync: {dropped:?}"
    );

    let fired = CancellationToken::new();
    fired.cancel();
    let end = session.resume_run(fired).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 0));
    assert_eq!(
        end.last.kind(),
        Kind::User,
        "the run's last entry is the input"
    );
    assert_eq!(
        store.appends().last(),
        Some(&(0, Durability::Synced)),
        "the run's last entry is synced however the run ends (design §3.3), though another run wrote it"
    );
}

#[tokio::test]
async fn a_run_that_writes_nothing_after_a_reopen_still_ends_with_the_journal_synced() {
    let store = Recording::new();
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .build(vec![Step::hang(&["The "])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut run = pin!(session.prompt(
            UserInput::typed("Describe the sea."),
            CancellationToken::new()
        ));
        for _ in 0..8 {
            assert!(run.as_mut().poll(&mut cx).is_pending());
        }
    }
    let dropped = store.appends();
    assert!(
        matches!(dropped.last(), Some(&(len, Durability::Written)) if len > 0),
        "the dropped run wrote its input and was dropped before its closing sync: {dropped:?}"
    );

    let id = session.id();
    drop(session);
    let session = rig.harness.open_session(&id).await.unwrap();
    let fired = CancellationToken::new();
    fired.cancel();
    let end = session.resume_run(fired).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 0));
    assert_eq!(
        end.last.kind(),
        Kind::User,
        "the run's last entry is the input"
    );
    assert_eq!(
        store.appends().last(),
        Some(&(0, Durability::Synced)),
        "the run's last entry is synced however the run ends (design §3.3), though another handle wrote it"
    );
}

async fn fresh() -> (Rig, Session) {
    let rig = rig().store(Tearing::new()).build(script());
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    (rig, session)
}

#[tokio::test]
async fn a_dropped_run_is_repaired_by_the_same_handles_next_call() {
    let mut seen = Seen::default();
    for k in 1.. {
        let (rig, session) = fresh().await;
        let mut events = session.events();
        if poll_then_drop(&session, k) {
            seen.points = k - 1;
            break;
        }
        assert_eq!(rig.engine.live.load(Ordering::SeqCst), 0, "k={k}");

        let end = session
            .prompt(UserInput::typed("Again."), CancellationToken::new())
            .await
            .unwrap_or_else(|error| panic!("k={k}: {error}"));
        assert_eq!(end.stop, Stop::EndTurn, "k={k}");
        repaired(&drain(&mut events), &mut seen);
        rig.path_is_whole(session.id()).await;

        let id = session.id();
        drop(session);
        let session = rig.harness.open_session(&id).await.unwrap();
        let mut events = session.events();
        assert!(
            !repaired(&drain(&mut events), &mut Seen::default()),
            "k={k}"
        );
    }
    assert_eq!(seen.points, POINTS);
    assert!(seen.cut, "some drop tore a line, which the repair cut");
    assert!(
        seen.not_run,
        "some drop left calls without results, which the repair answered"
    );
}

#[tokio::test]
async fn a_dropped_run_is_repaired_by_the_next_open() {
    let mut seen = Seen::default();
    for k in 1.. {
        let (rig, session) = fresh().await;
        if poll_then_drop(&session, k) {
            seen.points = k - 1;
            break;
        }
        let id = session.id();
        drop(session);
        let session = rig.harness.open_session(&id).await.unwrap();
        let mut events = session.events();
        let first = drain(&mut events);
        if repaired(&first, &mut seen) {
            assert!(
                matches!(first.first(), Some(Event::JournalRepaired { .. })),
                "k={k}"
            );
        }
        rig.path_is_whole(id).await;
        let end = session
            .prompt(UserInput::typed("Again."), CancellationToken::new())
            .await
            .unwrap_or_else(|error| panic!("k={k}: {error}"));
        assert_eq!(end.stop, Stop::EndTurn, "k={k}");
        for entry in rig.entries(id).await {
            if let EntryBody::Tool(tool) = &entry.body {
                assert!(
                    matches!(tool.result, ToolResult::NotRun | ToolResult::Error { .. }),
                    "k={k}: {:?}",
                    tool.result
                );
            }
        }
    }
    assert_eq!(seen.points, POINTS);
    assert!(seen.cut);
    assert!(seen.not_run);
}
