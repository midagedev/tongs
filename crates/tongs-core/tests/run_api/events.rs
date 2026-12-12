#![cfg(test)]
//! The event stream (design §12): the grammar of one run, and back-pressure: a reader that never reads loses events
//! with one exact `lagged` count, the run never waits for it, and the journal keeps everything.

use tongs_core::clock::Clock;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::EntryBody;
use tongs_core::events::{Event, RunStart, TurnEnd, Wait};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::{EventCapacity, Limits, SessionSpec, Stop, UserInput};
use tongs_core::speed::Speed;
use tongs_core::units::{Millis, Tokens};

use super::support::{Step, drain, engine_id, rig};

#[tokio::test]
async fn one_run_reads_as_its_grammar() {
    let rig = rig().build(vec![
        Step::reply(&["Hel", "lo."])
            .reasoning(&["Greet."])
            .usage(30, 0),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let start = rig.clock.now();
    let end = session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await
        .unwrap();
    let usage = Usage {
        reused: Reused::Reported {
            prompt: Tokens::new(30),
            cached: Tokens::new(0),
        },
        completion: None,
    };
    assert_eq!(
        drain(&mut events),
        [
            Event::RunStarted {
                how: RunStart::Prompt,
                engine: engine_id()
            },
            Event::TurnStarted { turn: 1 },
            Event::Waiting {
                wait: Wait::RequestSent {
                    reread_estimate: None,
                    first_token_limit: None
                },
                since: start
            },
            Event::FirstToken {
                waited: Millis::new(0)
            },
            Event::ThoughtDelta {
                text: "Greet.".into()
            },
            Event::TextDelta { text: "Hel".into() },
            Event::TextDelta { text: "lo.".into() },
            Event::TurnEnded {
                turn: 1,
                entry: end.last.id,
                end: TurnEnd::Answered {
                    finish: Some("stop".into())
                },
                usage,
                reread: Some(Tokens::new(30)),
                verdict: Verdict::NoFloor,
                speed: Some(Speed {
                    first_token: Some(Millis::new(0)),
                    decode: None,
                    prompt: None,
                    wall: Millis::new(0)
                }),
                model: None,
            },
            Event::RunEnded {
                stop: Stop::EndTurn,
                turns: 1
            },
        ]
    );
}

#[tokio::test]
async fn a_reader_that_never_reads_loses_events_never_the_journal() {
    const PIECES: usize = 50;
    let pieces: Vec<&'static str> = (0..PIECES).map(|_| "word ").collect();
    let limits = Limits {
        events: EventCapacity::new(8).unwrap(),
        ..Limits::default()
    };
    let rig = rig().limits(limits).build(vec![Step::reply(&pieces)]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut slow = session.events();
    let end = session
        .prompt(UserInput::typed("Talk."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);

    // run_started, turn_started, waiting, first_token, 50 deltas, turn_ended, run_ended: 56 sent, 8 kept.
    let sent = PIECES as u64 + 6;
    let read = drain(&mut slow);
    assert_eq!(read[0], Event::Lagged { dropped: sent - 8 });
    assert_eq!(read.len(), 1 + 8);
    assert!(matches!(
        read.last(),
        Some(Event::RunEnded {
            stop: Stop::EndTurn,
            turns: 1
        })
    ));
    let EntryBody::Assistant(assistant) = &end.last.body else {
        panic!("an assistant entry");
    };
    assert_eq!(assistant.answer.text, "word ".repeat(PIECES));
    let entries = rig.entries(session.id()).await;
    assert_eq!(entries.last(), Some(&end.last));
}

#[tokio::test]
async fn a_later_reader_reads_from_its_subscription_on() {
    let rig = rig().build(vec![Step::reply(&["one"]), Step::reply(&["two"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut first = session.events();
    session
        .prompt(UserInput::typed("1"), CancellationToken::new())
        .await
        .unwrap();
    let mut later = session.events();
    session
        .prompt(UserInput::typed("2"), CancellationToken::new())
        .await
        .unwrap();
    let texts = |events: Vec<Event>| -> Vec<String> {
        events
            .into_iter()
            .filter_map(|event| {
                if let Event::TextDelta { text } = event {
                    Some(text.to_string())
                } else {
                    None
                }
            })
            .collect()
    };
    assert_eq!(texts(drain(&mut first)), ["one", "two"]);
    assert_eq!(texts(drain(&mut later)), ["two"]);
}
