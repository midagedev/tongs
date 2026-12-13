//! The idle limit's watch with no engine and no clock: a call that ends when its token fires, a timer the test fires, and
//! the order of what is ready decided by the watch's own rule (R42).

use std::sync::Mutex;
use std::sync::PoisonError;

use super::*;
use crate::engine::Answer;
use crate::outcome::{Reused, Usage};
use crate::speed::Told;

/// A timer that completes only when the test fires it, and records every sleep it was asked for.
struct TestTimer {
    fire: Notify,
    asked: Mutex<Vec<Millis>>,
}

impl TestTimer {
    fn new() -> Self {
        Self {
            fire: Notify::new(),
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<Millis> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Timer for TestTimer {
    fn sleep(&self, duration: Millis) -> BoxFuture<'_, ()> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(duration);
        Box::pin(async move { self.fire.notified().await })
    }
}

/// Lets the watch under test run to its next wait: `join!` polls its branches in a rotating order, so one yield does not say
/// which branch ran first. A count of yields, not a time.
async fn settle() {
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
}

const LIMIT: Millis = Millis::new(120_000);

fn arrived() -> Answer {
    Answer {
        text: "Par".to_owned(),
        ..Answer::default()
    }
}

fn completed() -> Completion {
    Completion {
        answer: Answer {
            text: "Whole.".to_owned(),
            finish: Some("stop".to_owned()),
            ..Answer::default()
        },
        usage: Usage {
            reused: Reused::NotReported,
            completion: None,
        },
        cache_refused: None,
        told: Told::default(),
        model: None,
    }
}

/// A call that ends only when `stop` fires, with what arrived as a cancelled stream does.
fn hung(stop: &CancellationToken) -> BoxFuture<'_, Result<Completion, EngineError>> {
    Box::pin(async move {
        stop.cancelled().await;
        Err(EngineError::Cancelled {
            partial: Box::new(arrived()),
        })
    })
}

#[tokio::test]
async fn a_stream_that_began_and_then_says_nothing_is_a_stall_that_keeps_what_arrived() {
    let (outer, pulse, timer) = (CancellationToken::new(), Pulse::default(), TestTimer::new());
    let stop = outer.child_token();
    let (ended, ()) = tokio::join!(
        idle_within(hung(&stop), &pulse, &timer, LIMIT, &stop, &outer),
        async {
            pulse.beat();
            tokio::task::yield_now().await;
            timer.fire.notify_one();
        }
    );
    let Err(EngineError::StreamStalled { idle, partial }) = ended else {
        panic!("the silence is a stall: {ended:?}");
    };
    assert_eq!(idle, LIMIT);
    assert_eq!(
        partial.text, "Par",
        "what arrived comes back with the stall"
    );
    assert!(
        stop.is_cancelled(),
        "the engine was stopped through its own token"
    );
    assert!(!outer.is_cancelled(), "and the run's token was not");
}

#[tokio::test]
async fn before_the_first_delta_no_timer_runs_and_nothing_is_a_stall() {
    let (outer, pulse, timer) = (CancellationToken::new(), Pulse::default(), TestTimer::new());
    let stop = outer.child_token();
    // The call ends after a few turns of the scheduler with no delta ever: a cold prompt still being read.
    let call: BoxFuture<'_, Result<Completion, EngineError>> = Box::pin(async {
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        Ok(completed())
    });
    timer.fire.notify_one();
    let ended = idle_within(call, &pulse, &timer, LIMIT, &stop, &outer).await;
    assert!(
        matches!(ended, Ok(ref done) if done.answer.text == "Whole."),
        "{ended:?}"
    );
    assert!(
        timer.asked().is_empty(),
        "the limit starts at the first delta, so no sleep was asked for before it"
    );
}

#[tokio::test]
async fn every_delta_arms_the_timer_again_and_only_a_timer_that_runs_out_after_the_last_one_is_a_stall()
 {
    let (outer, pulse, timer) = (CancellationToken::new(), Pulse::default(), TestTimer::new());
    let stop = outer.child_token();
    let (ended, ()) = tokio::join!(
        idle_within(hung(&stop), &pulse, &timer, LIMIT, &stop, &outer),
        async {
            pulse.beat();
            settle().await;
            assert_eq!(timer.asked(), [LIMIT], "armed by the first delta");
            pulse.beat();
            settle().await;
            assert_eq!(timer.asked(), [LIMIT, LIMIT], "armed again by the second");
            assert!(!stop.is_cancelled(), "two deltas apart are no stall");
            timer.fire.notify_one();
        }
    );
    assert!(
        matches!(ended, Err(EngineError::StreamStalled { .. })),
        "{ended:?}"
    );
}

#[tokio::test]
async fn an_answer_that_finished_as_the_stall_was_called_is_the_answer() {
    let (outer, pulse, timer) = (CancellationToken::new(), Pulse::default(), TestTimer::new());
    let stop = outer.child_token();
    // The call finishes whole even though its token fired: the answer wins over the stall.
    let call: BoxFuture<'_, Result<Completion, EngineError>> = Box::pin(async {
        stop.cancelled().await;
        Ok(completed())
    });
    let (ended, ()) = tokio::join!(
        idle_within(call, &pulse, &timer, LIMIT, &stop, &outer),
        async {
            pulse.beat();
            tokio::task::yield_now().await;
            timer.fire.notify_one();
        }
    );
    assert!(
        matches!(ended, Ok(ref done) if done.answer.text == "Whole."),
        "{ended:?}"
    );
}

#[tokio::test]
async fn a_run_cancelled_in_the_same_moment_ends_cancelled_not_stalled() {
    let (outer, pulse, timer) = (CancellationToken::new(), Pulse::default(), TestTimer::new());
    let stop = outer.child_token();
    let (ended, ()) = tokio::join!(
        idle_within(hung(&stop), &pulse, &timer, LIMIT, &stop, &outer),
        async {
            pulse.beat();
            tokio::task::yield_now().await;
            // The person's token and the timer are both ready: the token's reading stands.
            outer.cancel();
            timer.fire.notify_one();
        }
    );
    assert!(
        matches!(ended, Err(EngineError::Cancelled { .. })),
        "{ended:?}"
    );
}

/// Added 2026-12-13: after the first delta, whatever the connection says re-arms the timer as a delta does, so a server
/// that keeps a long call alive with comments is never cut at the limit. FAIL-first: only deltas armed the timer, and the
/// silence between them was the whole stall.
#[tokio::test]
async fn after_the_first_delta_whatever_the_connection_says_arms_the_timer_again() {
    let (outer, pulse, timer) = (CancellationToken::new(), Pulse::default(), TestTimer::new());
    let stop = outer.child_token();
    let (ended, ()) = tokio::join!(
        idle_within(hung(&stop), &pulse, &timer, LIMIT, &stop, &outer),
        async {
            pulse.beat();
            settle().await;
            assert_eq!(timer.asked(), [LIMIT], "armed by the first delta");
            for armed in 2..=4 {
                pulse.heard();
                settle().await;
                assert_eq!(
                    timer.asked().len(),
                    armed,
                    "a comment, an empty delta or a usage chunk arms it again"
                );
                assert!(!stop.is_cancelled(), "a connection that speaks is no stall");
            }
            timer.fire.notify_one();
        }
    );
    assert!(
        matches!(ended, Err(EngineError::StreamStalled { .. })),
        "and only the silence after the last of them is one: {ended:?}"
    );
}

/// Added 2026-12-13: before the first delta what the connection says begins nothing: a server may send keep-alives while a
/// cold prompt is read, and the limit still starts at the first delta.
#[tokio::test]
async fn before_the_first_delta_what_the_connection_says_does_not_begin_the_limit() {
    let (outer, pulse, timer) = (CancellationToken::new(), Pulse::default(), TestTimer::new());
    let stop = outer.child_token();
    let (ended, ()) = tokio::join!(
        idle_within(hung(&stop), &pulse, &timer, LIMIT, &stop, &outer),
        async {
            pulse.heard();
            pulse.heard();
            settle().await;
            assert!(
                timer.asked().is_empty(),
                "keep-alives before a delta ask for no timer: {:?}",
                timer.asked()
            );
            pulse.beat();
            settle().await;
            assert_eq!(timer.asked(), [LIMIT], "the first delta begins it");
            timer.fire.notify_one();
        }
    );
    assert!(
        matches!(ended, Err(EngineError::StreamStalled { .. })),
        "{ended:?}"
    );
}
