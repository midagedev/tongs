#![cfg(test)]
//! Speed (design §4.4) through the run API: what each answered request measured of the engine, from the server's
//! `timings`, from the clock seat alone, or not at all. Time is the rig's fixed clock, which a scripted step moves as it
//! streams (`Step::paced`), so every figure below is the arithmetic of the numbers the script names and no test sleeps.

use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::{CancellationToken, EngineError};
use tongs_core::entry::{Entry, EntryBody};
use tongs_core::events::{Event, TurnEnd};
use tongs_core::run::{SessionSpec, UserInput};
use tongs_core::speed::{Decode, Pace, Prefill, Rate, Speed, Told, Totals};
use tongs_core::tools::AllowAll;
use tongs_core::units::{Millis, Tokens};

use super::support::{End, Step, TempDir, drain, http, rig, tool_spec};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

/// `tokens` at `milli` thousandths of a token a second.
fn pace(tokens: u64, milli: u64) -> Pace {
    Pace {
        tokens: Tokens::new(tokens),
        rate: Rate::try_from(milli).expect("a rate"),
    }
}

/// The speed of each turn that ended, in order.
fn speeds(events: &[Event]) -> Vec<Option<Speed>> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::TurnEnded { speed, .. } = event {
                Some(*speed)
            } else {
                None
            }
        })
        .collect()
}

/// The speed each `assistant` entry holds, in order.
fn journaled(entries: &[Arc<Entry>]) -> Vec<Option<Speed>> {
    entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Assistant(assistant) = &entry.body {
                Some(assistant.speed)
            } else {
                None
            }
        })
        .collect()
}

/// One prompt over `step`; the speed its turn ended with, and the one its entry holds.
async fn one(step: Step) -> (Option<Speed>, Option<Speed>) {
    let rig = rig().build(vec![step]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    session
        .prompt(typed("Say hello."), CancellationToken::new())
        .await
        .unwrap();
    let event = speeds(&drain(&mut events));
    let entry = journaled(&rig.entries(session.id()).await);
    assert_eq!((event.len(), entry.len()), (1, 1), "one turn, one entry");
    (event[0], entry[0])
}

#[tokio::test]
async fn a_server_that_timed_both_phases_gives_both_figures_as_the_servers_and_the_clock_gives_the_wait()
 {
    // Deltas at 400, 500 and 600 ms after the request, the answer whole at 650.
    let told = Told {
        prefill: Some(Prefill(pace(14, 112_746))),
        decode: Some(pace(59, 47_232)),
    };
    let (event, entry) = one(Step::reply(&["Hel", "lo ", "you"])
        .paced(400, 100, 50)
        .completion(59)
        .told(told))
    .await;
    let expected = Speed {
        first_token: Some(Millis::new(400)),
        decode: Some(Decode::Server(pace(59, 47_232))),
        prompt: Some(Prefill(pace(14, 112_746))),
        wall: Millis::new(650),
    };
    assert_eq!(
        event,
        Some(expected),
        "the server's rates, the first delta 400 ms after the request, 650 ms in all"
    );
    assert_eq!(
        entry,
        Some(expected),
        "and the entry the journal holds is the event's"
    );
}

#[tokio::test]
async fn a_server_that_gave_only_usage_is_measured_on_the_clock_for_decode_and_gives_no_prompt_rate()
 {
    // Deltas at 400, 1,400 and 2,400 ms: 100 tokens over the 2,000 ms from the first delta to the last.
    let (event, _) = one(Step::reply(&["Hel", "lo ", "you"])
        .paced(400, 1_000, 0)
        .completion(100))
    .await;
    assert_eq!(
        event,
        Some(Speed {
            first_token: Some(Millis::new(400)),
            decode: Some(Decode::Clock(pace(100, 50_000))),
            prompt: None,
            wall: Millis::new(2_400),
        }),
        "50 tokens a second, named as the clock's; prompt processing has no clock form, so it is absent"
    );
}

#[tokio::test]
async fn a_server_that_gave_neither_gives_the_wait_and_nothing_else() {
    let (event, _) = one(Step::reply(&["Hel", "lo ", "you"]).paced(300, 10, 0)).await;
    assert_eq!(
        event,
        Some(Speed {
            first_token: Some(Millis::new(300)),
            decode: None,
            prompt: None,
            wall: Millis::new(320),
        }),
        "no tokens were counted, so no rate is claimed: each is absent, never zero"
    );
}

#[tokio::test]
async fn the_clock_rate_needs_a_span_of_a_quarter_second() {
    // Three deltas with a gap of 124 ms span 248 ms: under the bound. A gap of 125 ms spans 250 ms: at it.
    let (under, _) = one(Step::reply(&["a", "b", "c"])
        .paced(100, 124, 0)
        .completion(100))
    .await;
    assert_eq!(
        under.map(|speed| speed.decode),
        Some(None),
        "a 248 ms span is under 250 ms: no rate over a burst"
    );
    let (at, _) = one(Step::reply(&["a", "b", "c"])
        .paced(100, 125, 0)
        .completion(100))
    .await;
    assert_eq!(
        at.map(|speed| speed.decode),
        Some(Some(Decode::Clock(pace(100, 400_000)))),
        "a 250 ms span is at the bound: 100 tokens in a quarter of a second"
    );
}

#[tokio::test]
async fn the_first_token_is_the_first_delta_of_any_kind() {
    // Reasoning arrives at 700 ms and the text at 800: the person waited 700 ms for something.
    let (event, _) = one(Step::reply(&["ok"])
        .reasoning(&["think"])
        .paced(700, 100, 0))
    .await;
    assert_eq!(
        event.and_then(|speed| speed.first_token),
        Some(Millis::new(700)),
        "the reasoning delta is the first token, not the text after it"
    );
}

#[tokio::test]
async fn a_run_of_two_requests_totals_tokens_over_time_and_keeps_the_first_requests_wait() {
    let dir = TempDir::new("speed-two");
    dir.file("a.txt", "alpha\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        // Request 1: text at 200 ms, the call at 300 ms; 40 tokens at 80 a second (0.5 s), the prompt 1,000 at 2,000.
        Step::reply(&["Let me look."])
            .call("c1", "read", &json!({"path": "a.txt"}))
            .paced(200, 100, 0)
            .told(Told {
                prefill: Some(Prefill(pace(1_000, 2_000_000))),
                decode: Some(pace(40, 80_000)),
            }),
        // Request 2: 60 tokens at 30 a second (2 s), the prompt 500 at 1,000 (0.5 s).
        Step::reply(&["Done."]).paced(150, 100, 0).told(Told {
            prefill: Some(Prefill(pace(500, 1_000_000))),
            decode: Some(pace(60, 30_000)),
        }),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    session
        .prompt(typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    let per_request = speeds(&drain(&mut events));
    assert_eq!(per_request.len(), 2, "two model requests in the run");
    let [Some(first), Some(second)] = per_request[..] else {
        panic!("both requests carry a speed: {per_request:?}");
    };
    assert_eq!(
        (first.first_token, first.wall),
        (Some(Millis::new(200)), Millis::new(300)),
        "request 1: first delta at 200 ms, over at 300"
    );
    assert_eq!(
        (second.first_token, second.wall),
        (Some(Millis::new(150)), Millis::new(150)),
        "request 2: first delta at 150 ms, over at 150"
    );
    let totals = Totals::default().with(&first).with(&second);
    assert_eq!(
        totals.decode(),
        Some(Decode::Server(pace(100, 40_000))),
        "100 tokens over 0.5 s + 2 s: 40 tokens a second, not the mean of 80 and 30"
    );
    assert_eq!(
        totals.prompt(),
        Some(Prefill(pace(1_500, 1_500_000))),
        "1,500 prompt tokens over 0.5 s + 0.5 s"
    );
    assert_eq!(
        totals.first_token(),
        Some(Millis::new(200)),
        "the run's first token is the first request's"
    );
    assert_eq!(
        journaled(&rig.entries(session.id()).await),
        [Some(first), Some(second)],
        "both entries hold what their request measured"
    );
}

#[tokio::test]
async fn a_turn_that_did_not_finish_an_answer_has_no_speed() {
    let rig = rig().build(vec![Step::reply(&["The ", "sea"]).ending(End::Cut)]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let error = session
        .prompt(typed("Describe the sea."), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            tongs_core::run::RunError::Engine(EngineError::StreamCut { .. })
        ),
        "the stream was cut"
    );
    let ended: Vec<_> = drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::TurnEnded { end, speed, .. } = event {
                Some((matches!(end, TurnEnd::Partial { .. }), speed))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        ended,
        [(true, None)],
        "a `partial` entry's turn has no measurement to show: its rate would be over a cut stream"
    );
}

/// One prompt over `steps` (refusals, then an answer): the speed its turn ended with, the waits the timer was asked for,
/// and how long after the typed prompt the answer was journaled (the waits move the clock seat, so they are in it).
async fn after(steps: Vec<Step>) -> (Option<Speed>, Vec<Millis>, u64) {
    let rig = rig().build(steps);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    session
        .prompt(typed("Say hello."), CancellationToken::new())
        .await
        .unwrap();
    let speed = speeds(&drain(&mut events));
    assert_eq!(speed.len(), 1, "one turn ended");
    let entries = rig.entries(session.id()).await;
    let at = |wanted: fn(&EntryBody) -> bool| {
        entries
            .iter()
            .find(|entry| wanted(&entry.body))
            .map(|entry| entry.at.get())
            .unwrap()
    };
    let user = at(|body| matches!(body, EntryBody::User(_)));
    let answered = at(|body| matches!(body, EntryBody::Assistant(_)));
    (speed[0], rig.timer.slept(), answered - user)
}

#[tokio::test]
async fn a_request_that_waited_on_two_429s_reports_what_the_answered_attempt_measured_and_none_of_the_wait()
 {
    // The wait before an attempt is the retry's (`retry_wait_ms`, 1 s and 2 s here), not the answered attempt's: its
    // first token counts from its own send, and its wall from the same instant.
    // The engine said both rates: the wait could change nothing but the first token and the wall.
    let told_step = || {
        Step::reply(&["Hel", "lo ", "you"])
            .paced(400, 100, 50)
            .completion(59)
            .told(Told {
                prefill: Some(Prefill(pace(14, 112_746))),
                decode: Some(pace(59, 47_232)),
            })
    };
    // Only `usage`: the decode rate is the clock's, over the span from the first delta to the last.
    let clock_step = || {
        Step::reply(&["Hel", "lo ", "you"])
            .paced(400, 1_000, 0)
            .completion(100)
    };
    let told_speed = Speed {
        first_token: Some(Millis::new(400)),
        decode: Some(Decode::Server(pace(59, 47_232))),
        prompt: Some(Prefill(pace(14, 112_746))),
        wall: Millis::new(650),
    };
    let clock_speed = Speed {
        first_token: Some(Millis::new(400)),
        decode: Some(Decode::Clock(pace(100, 50_000))),
        prompt: None,
        wall: Millis::new(2_400),
    };
    let answers: [(&dyn Fn() -> Step, Speed); 2] =
        [(&told_step, told_speed), (&clock_step, clock_speed)];
    for (make, expected) in answers {
        let (plain, no_waits, plain_took) = after(vec![make()]).await;
        let (waited, waits, waited_took) = after(vec![
            Step::refuse(http(429, "rate_limit_error", None)),
            Step::refuse(http(429, "rate_limit_error", None)),
            make(),
        ])
        .await;
        assert_eq!(no_waits, [], "a request answered at once waits for nothing");
        assert_eq!(
            waits,
            [Millis::new(1_000), Millis::new(2_000)],
            "the two 429s were waited out on the timer seat"
        );
        assert_eq!(
            waited_took - plain_took,
            3_000,
            "the 3 s of waiting passed on the clock between the prompt and the answer"
        );
        assert_eq!(
            plain,
            Some(expected),
            "answered at once: the figures of the script"
        );
        assert_eq!(
            waited, plain,
            "the same rates, first token and wall after two 429s as after none: the wait is not in them"
        );
    }
}
