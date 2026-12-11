#![cfg(test)]
//! Retries (design §6.3): a refusal before any stream is sent again after 1 s and 4 s, or after `Retry-After` capped
//! at 30 s, on the timer seat (no wall time); a third refusal, any other status, and a stream that began end the run.

use tongs_core::compaction::Relief;
use tongs_core::engine::{CancellationToken, EngineError};
use tongs_core::events::{Event, Wait};
use tongs_core::run::{RunError, SessionSpec, Stop, UserInput};
use tongs_core::units::Millis;

use super::support::{End, Step, connect, drain, http, kinds, rig, server_error};

fn ms(values: &[u64]) -> Vec<Millis> {
    values.iter().copied().map(Millis::new).collect()
}

async fn run(
    steps: Vec<Step>,
) -> (
    super::support::Rig,
    Result<tongs_core::run::RunEnd, RunError>,
    Vec<Event>,
) {
    let rig = rig().build(steps);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let result = session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await;
    let events = drain(&mut events);
    (rig, result, events)
}

fn retries(events: &[Event]) -> Vec<(u32, u64, String)> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::Waiting {
                wait:
                    Wait::Retry {
                        attempt,
                        after,
                        why,
                    },
                ..
            } = event
            {
                Some((*attempt, after.get(), why.name().unwrap_or("").to_owned()))
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn a_connect_and_a_503_are_sent_again_after_1_s_then_4_s() {
    let (rig, result, events) = run(vec![
        Step::refuse(connect()),
        Step::refuse(http(503, "unavailable", None)),
        Step::reply(&["Hi."]),
    ])
    .await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.timer.slept(), ms(&[1_000, 4_000]));
    assert_eq!(
        retries(&events),
        [
            (1, 1_000, "connect".to_owned()),
            (2, 4_000, "http".to_owned())
        ]
    );
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|request| request.digest == seen[0].digest));
    // The waits moved the clock seat, not the wall: the answer is 5 s after the input.
    let entries = rig.entries(rig.store.list().await.unwrap()[0]).await;
    assert_eq!(entries[2].at.get() - entries[1].at.get(), 5_000);
}

#[tokio::test]
async fn retry_after_is_waited_up_to_30_s() {
    let (rig, result, _) = run(vec![
        Step::refuse(http(503, "unavailable", Some(60_000))),
        Step::refuse(http(502, "bad_gateway", Some(2_000))),
        Step::reply(&["Hi."]),
    ])
    .await;
    result.unwrap();
    assert_eq!(rig.timer.slept(), ms(&[30_000, 2_000]));
}

#[tokio::test]
async fn a_third_refusal_fails_the_run_and_writes_nothing_more() {
    let (rig, result, events) = run(vec![
        Step::refuse(http(504, "timeout", None)),
        Step::refuse(http(504, "timeout", None)),
        Step::refuse(http(504, "timeout", None)),
    ])
    .await;
    assert!(matches!(
        result,
        Err(RunError::Engine(EngineError::Http { status: 504, .. }))
    ));
    assert_eq!(rig.timer.slept(), ms(&[1_000, 4_000]));
    let entries = rig.entries(rig.store.list().await.unwrap()[0]).await;
    assert_eq!(kinds(&entries), ["header", "user"]);
    let Some(Event::RunFailed { refusal }) = events.last() else {
        panic!("run_failed last: {events:?}");
    };
    assert_eq!(refusal.name(), Some("http"));
}

#[tokio::test]
async fn other_statuses_are_not_sent_again() {
    for status in [400, 401, 404, 429, 500] {
        let (rig, result, _) = run(vec![Step::refuse(http(
            status,
            "invalid_request_error",
            None,
        ))])
        .await;
        assert!(
            matches!(result, Err(RunError::Engine(EngineError::Http { status: s, .. })) if s == status),
            "{status}"
        );
        assert!(rig.timer.slept().is_empty(), "{status}");
    }
}

#[tokio::test]
async fn a_full_context_is_context_full() {
    let (rig, result, events) = run(vec![Step::refuse(http(
        400,
        "exceed_context_size_error",
        None,
    ))])
    .await;
    let error = result.unwrap_err();
    assert!(matches!(&error, RunError::ContextFull { error, .. } if error.message == "refused"));
    assert!(error.to_string().starts_with("context_full: "));
    assert!(rig.timer.slept().is_empty());
    let Some(Event::RunFailed { refusal }) = events.last() else {
        panic!("run_failed last");
    };
    assert_eq!(refusal.name(), Some("context_full"));
    // RE-PIN 2026-12-11 (tongs130, T2): this session holds one turn and the engine refused it, so a compaction has nothing
    // before it to summarize (`LastTurnAlone`); the advice named `/compact`-style compaction, which could not succeed. The
    // next step is the one the path allows. FAIL-first: the old text, "compact, or branch earlier", was this line's value.
    assert_eq!(
        refusal.relief(),
        Some(Relief::Alone),
        "one turn alone: nothing to summarize"
    );
    assert_eq!(refusal.next_step(), Some(Relief::Alone.advice()));
}

#[tokio::test]
async fn a_stream_that_began_is_never_sent_again() {
    let (rig, result, _) = run(vec![
        Step::reply(&["Par"]).ending(End::Error(server_error("server_error", "boom"))),
        Step::reply(&["never sent"]),
    ])
    .await;
    assert!(matches!(
        result,
        Err(RunError::Engine(EngineError::StreamError { .. }))
    ));
    assert!(rig.timer.slept().is_empty());
    assert_eq!(rig.engine.seen().len(), 1);
}
