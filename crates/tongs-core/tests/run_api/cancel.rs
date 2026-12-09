#![cfg(test)]
//! Cancellation by token, state by state (design §6.2's table, the token column), and what the next open and the
//! next call see.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use tongs_core::engine::CancellationToken;
use tongs_core::entry::{Ended, EntryBody, ToolResult};
use tongs_core::events::{Event, Wait};
use tongs_core::ids::SessionId;
use tongs_core::run::{SessionSpec, Stop, UserInput};
use tongs_core::store::{Durability, Store};

use super::support::{NeverTimer, Recording, Step, drain, http, kinds, rig, within};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

#[tokio::test]
async fn rendering_a_fired_token_sends_nothing_and_resume_sends_the_input() {
    let rig = rig().build(vec![Step::reply(&["Hi."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let end = session.prompt(typed("Hello."), cancel).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 0));
    assert!(rig.engine.seen().is_empty(), "nothing was sent");
    let entries = rig.entries(session.id()).await;
    assert_eq!(kinds(&entries), ["header", "user"]);
    assert_eq!(end.last, entries[1]);

    let end = session.resume_run(CancellationToken::new()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
}

/// Runs `step` and fires the token once `ready` matches an event; returns the session's id and its events. The run's
/// last write is synced.
async fn cancel_when(
    step: Step,
    ready: fn(&Event) -> bool,
) -> (super::support::Rig, SessionId, Vec<Event>) {
    let store = Recording::new();
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .timer(Arc::new(NeverTimer))
        .build(vec![step]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let cancel = CancellationToken::new();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(typed("Describe the sea."), cancel).await }
    });
    let mut seen = Vec::new();
    within(async {
        loop {
            let event = events.next().await.unwrap();
            let fire = ready(&event);
            seen.push(event);
            if fire {
                break;
            }
        }
    })
    .await;
    cancel.cancel();
    let end = run.await.unwrap().unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 1));
    seen.extend(drain(&mut events));
    assert_eq!(
        store.appends().last().map(|&(_, durability)| durability),
        Some(Durability::Synced)
    );
    let id = session.id();
    drop(session);
    (rig, id, seen)
}

#[tokio::test]
async fn waiting_a_fired_token_journals_an_empty_partial_synced() {
    let (rig, id, _) = cancel_when(Step::hang(&[]), |event| {
        matches!(
            event,
            Event::Waiting {
                wait: Wait::RequestSent { .. },
                ..
            }
        )
    })
    .await;
    let entries = rig.entries(id).await;
    assert_eq!(kinds(&entries), ["header", "user", "partial"]);
    let EntryBody::Partial(partial) = &entries[2].body else {
        panic!("a partial entry");
    };
    assert_eq!(partial.ended, Ended::Cancelled);
    assert_eq!(partial.answer.text, "");
}

#[tokio::test]
async fn streaming_a_fired_token_journals_what_arrived_and_the_next_open_adds_nothing() {
    let (rig, id, events) = cancel_when(Step::hang(&["The ", "sea"]), |event| {
        matches!(event, Event::TextDelta { .. })
    })
    .await;
    let entries = rig.entries(id).await;
    assert_eq!(kinds(&entries), ["header", "user", "partial"]);
    let EntryBody::Partial(partial) = &entries[2].body else {
        panic!("a partial entry");
    };
    assert_eq!(partial.ended, Ended::Cancelled);
    assert!(partial.answer.text.starts_with("The "));
    assert!(matches!(
        events.last(),
        Some(Event::RunEnded {
            stop: Stop::Cancelled,
            turns: 1
        })
    ));
    assert_eq!(rig.engine.live.load(Ordering::SeqCst), 0);

    // The next open finds nothing to repair, and resume sends the same list again.
    rig.engine.push(vec![Step::reply(&["The sea is wide."])]);
    let session = rig.harness.open_session(&id).await.unwrap();
    let mut events = session.events();
    session.resume_run(CancellationToken::new()).await.unwrap();
    assert!(
        !drain(&mut events)
            .iter()
            .any(|event| matches!(event, Event::JournalRepaired { .. }))
    );
    let seen = rig.engine.seen();
    assert_eq!(seen[1].digest, seen[0].digest);
}

#[tokio::test]
async fn a_retry_wait_cut_by_the_token_sends_nothing_more() {
    let (rig, id, events) = cancel_when(Step::refuse(http(503, "unavailable", None)), |event| {
        matches!(
            event,
            Event::Waiting {
                wait: Wait::Retry { .. },
                ..
            }
        )
    })
    .await;
    assert_eq!(rig.engine.seen().len(), 1);
    assert_eq!(kinds(&rig.entries(id).await), ["header", "user"]);
    assert!(matches!(
        events.last(),
        Some(Event::RunEnded {
            stop: Stop::Cancelled,
            ..
        })
    ));
}

#[tokio::test]
async fn deciding_a_fired_token_writes_the_answer_and_cancels_its_calls() {
    let token = CancellationToken::new();
    // Appends: the user entry, then the assistant entry (the second): the token fires as it lands.
    let store = Recording::new();
    store.fire_on(2, token.clone());
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .build(vec![
            Step::reply(&["Reading."]).calls(&[("c1", "read"), ("c2", "read")]),
        ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Fix it."), token).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 1));
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "assistant", "tool", "tool"]
    );
    for entry in &entries[3..] {
        let EntryBody::Tool(tool) = &entry.body else {
            panic!("a tool entry");
        };
        assert_eq!(tool.result, ToolResult::Cancelled);
    }
    assert_eq!(end.last, entries[4]);
    rig.path_is_whole(session.id()).await;

    // The answer, its cancelled results, then the run's sync: its last write is synced.
    let appends = store.appends();
    assert_eq!(appends.len(), 5);
    assert_eq!(appends.last(), Some(&(0, Durability::Synced)));

    // The next open adds nothing.
    let id = session.id();
    drop(session);
    let session = rig.harness.open_session(&id).await.unwrap();
    let mut events = session.events();
    assert!(drain(&mut events).is_empty());
}
