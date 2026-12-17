#![cfg(test)]
// RE-PIN(2026-12-17): under a time limit a request-rate 429 is sent again past the 15th retry, every 30 s while a wait
// and 30 s more fit in the time left, and no wait is begun that would not end before the limit; with no limit nothing
// changes. FAIL-first against the old policy: the run ends after 15 retries with most of its limit left.
// RE-PIN(2026-12-16): a request-rate 429 (not a spent quota or balance) is sent again up to 15 times: the five waits of
// the schedule, then a fixed 30 s ten times (331 s in all), a 16th refusal ends the run; past the fifth retry a
// `Retry-After` shorter than the step waits the step and a longer one up to the cap wins, so a server that says 1 s ten
// times is not given up on after 15 s; a 429 that names a spent quota (z.ai `1309`, OpenAI `insufficient_quota`) ends the
// run `quota_spent` at once. FAIL-first against the old policy (five retries for every 429, a spent quota waited for):
// the waits are 30 s past the fifth, a short hint is raised, and the named quota arm is not there.
// RE-PIN(2026-12-12): Retries (design §6.3): a refusal before any stream (502, 503, 504, 529, and a lost connection once
// the run was answered) is sent again up to five times, after 1, 2, 4, 8 and 16 s spread by the jitter seat or after
// `Retry-After` (seconds or a date) up to 60 s, on the timer seat (no wall time); a sixth refusal, a `Retry-After` over
// the cap, any other status, and a stream that began end the run, and a run that got through after retries journals what
// one with none does. Each with its FAIL-first against the old policy (2 retries, 1 s and 4 s, a 30 s cap on
// `Retry-After`, 429 not retried, a lost connection retried on the first request): the waits are the five of the
// schedule, the cap is 60 s and a longer wait is not waited, 429 and 529 are retried, and a connection refused before the
// run was ever answered fails at once. Derivation: a hosted service answers a burst's excess with 429, and another
// harness's five retries got through where the first refusal ended the run at 0.5 s.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use tongs_core::BoxFuture;
use tongs_core::clock::Clock;
use tongs_core::compaction::Relief;
use tongs_core::engine::{CancellationToken, EngineError, RetryAfter, ServerError};
use tongs_core::entry::EntryBody;
use tongs_core::events::{Event, RetryCause, Wait};
use tongs_core::run::{
    Deadline, FixedJitter, GaveUp, Limits, RunError, SessionSpec, Stop, Timer, UnreadableMark,
    UserInput,
};
use tongs_core::tools::AllowAll;
use tongs_core::units::{Millis, UnixMillis};

use super::support::{
    End, NeverTimer, Step, TempDir, connect, drain, http, http_hint, kinds, rig, server_error,
    tool_spec, within,
};

const BASE: u64 = 1_765_000_000_000;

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

async fn run_by(
    limit: u64,
    steps: Vec<Step>,
) -> (
    super::support::Rig,
    Result<tongs_core::run::RunEnd, RunError>,
    Vec<Event>,
) {
    let rig = rig().build(steps);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session
        .set_deadline(Some(Deadline::counted_from(
            rig.clock.now(),
            Millis::new(limit),
        )))
        .unwrap();
    let mut events = session.events();
    let result = session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await;
    let events = drain(&mut events);
    (rig, result, events)
}

fn retries(events: &[Event]) -> Vec<(u32, u32, u64, RetryCause, String)> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::Waiting {
                wait:
                    Wait::Retry {
                        attempt,
                        of,
                        after,
                        cause,
                        why,
                    },
                ..
            } = event
            {
                Some((
                    *attempt,
                    *of,
                    after.get(),
                    *cause,
                    why.name().unwrap_or("").to_owned(),
                ))
            } else {
                None
            }
        })
        .collect()
}

fn refusals(n: usize, error: impl Fn() -> EngineError) -> Vec<Step> {
    (0..n).map(|_| Step::refuse(error())).collect()
}

struct StillTimer;

impl Timer for StillTimer {
    fn sleep(&self, _duration: Millis) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn a_503_and_a_502_are_sent_again_after_1_s_then_2_s_and_each_wait_is_an_event() {
    let (rig, result, events) = run(vec![
        Step::refuse(http(503, "unavailable", None)),
        Step::refuse(http(502, "bad_gateway", None)),
        Step::reply(&["Hi."]),
    ])
    .await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.timer.slept(), ms(&[1_000, 2_000]));
    assert_eq!(
        retries(&events),
        [
            (1, 5, 1_000, RetryCause::Status(503), "http".to_owned()),
            (2, 5, 2_000, RetryCause::Status(502), "http".to_owned()),
        ],
        "the retry's number, the rule's count, the wait and what refused it, in the event"
    );
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|request| request.digest == seen[0].digest));
    let entries = rig.entries(rig.store.list().await.unwrap()[0]).await;
    assert_eq!(entries[2].at.get() - entries[1].at.get(), 3_000);
}

struct CancelOnSleep {
    at: usize,
    slept: AtomicUsize,
    token: CancellationToken,
}

impl Timer for CancelOnSleep {
    fn sleep(&self, _duration: Millis) -> BoxFuture<'_, ()> {
        let made = self.slept.fetch_add(1, Ordering::SeqCst) + 1;
        if made >= self.at {
            self.token.cancel();
            Box::pin(std::future::pending())
        } else {
            Box::pin(std::future::ready(()))
        }
    }
}

#[tokio::test]
async fn a_request_rate_429_waits_past_the_old_31_s_and_then_answers() {
    let (rig, result, events) = run(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::reply(&["Hi."]),
    ])
    .await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(
        rig.timer.slept(),
        ms(&[1_000, 2_000, 4_000, 8_000, 16_000, 30_000]),
        "the sixth retry waits the fixed 30 s step after the five waits"
    );
    assert_eq!(
        retries(&events)
            .iter()
            .map(|(attempt, of, ..)| (*attempt, *of))
            .collect::<Vec<_>>(),
        [(1, 15), (2, 15), (3, 15), (4, 15), (5, 15), (6, 15)]
    );
    assert_eq!(rig.engine.seen().len(), 7, "the request went seven times");
    assert_eq!(rig.engine.left(), 0);
}

#[tokio::test]
async fn a_quota_spent_429_ends_at_once_with_its_own_name() {
    let expired = || ServerError {
        kind: None,
        code: Some("1309".to_owned()),
        message: "Your GLM Coding Plan package has expired and is temporarily unavailable."
            .to_owned(),
    };
    let (rig, result, events) = run(vec![
        Step::refuse(EngineError::Http {
            status: 429,
            error: expired(),
            retry_after: None,
        }),
        Step::refuse(EngineError::Http {
            status: 429,
            error: expired(),
            retry_after: None,
        }),
        Step::refuse(EngineError::Http {
            status: 429,
            error: expired(),
            retry_after: None,
        }),
        Step::refuse(EngineError::Http {
            status: 429,
            error: expired(),
            retry_after: None,
        }),
        Step::refuse(EngineError::Http {
            status: 429,
            error: expired(),
            retry_after: None,
        }),
        Step::refuse(EngineError::Http {
            status: 429,
            error: expired(),
            retry_after: None,
        }),
    ])
    .await;
    let error = result.unwrap_err();
    assert!(
        error.to_string().starts_with("quota_spent: "),
        "a spent quota has its own name: {error}"
    );
    assert!(
        error.to_string().contains("the quota or balance is spent"),
        "{error}"
    );
    assert!(
        !error.to_string().contains("wait a while"),
        "a spent quota does not say to wait: {error}"
    );
    assert!(
        rig.timer.slept().is_empty(),
        "no wait: {:?}",
        rig.timer.slept()
    );
    assert_eq!(rig.engine.seen().len(), 1, "the request went once");
    let Some(Event::RunFailed { refusal }) = events.last() else {
        panic!("run_failed last: {events:?}");
    };
    assert_eq!(refusal.name(), Some("quota_spent"));
}

#[tokio::test]
async fn an_openai_insufficient_quota_429_ends_at_once_with_its_own_name() {
    for (kind, code) in [
        (Some("insufficient_quota"), None),
        (None, Some("insufficient_quota")),
    ] {
        let error = || ServerError {
            kind: kind.map(str::to_owned),
            code: code.map(str::to_owned),
            message: "You exceeded your current quota".to_owned(),
        };
        let (rig, result, _) = run(vec![
            Step::refuse(EngineError::Http {
                status: 429,
                error: error(),
                retry_after: None,
            }),
            Step::refuse(EngineError::Http {
                status: 429,
                error: error(),
                retry_after: None,
            }),
            Step::refuse(EngineError::Http {
                status: 429,
                error: error(),
                retry_after: None,
            }),
            Step::refuse(EngineError::Http {
                status: 429,
                error: error(),
                retry_after: None,
            }),
            Step::refuse(EngineError::Http {
                status: 429,
                error: error(),
                retry_after: None,
            }),
            Step::refuse(EngineError::Http {
                status: 429,
                error: error(),
                retry_after: None,
            }),
        ])
        .await;
        let error = result.unwrap_err();
        assert!(
            error.to_string().starts_with("quota_spent: "),
            "{kind:?}/{code:?}: {error}"
        );
        assert!(
            rig.timer.slept().is_empty(),
            "{kind:?}/{code:?}: {:?}",
            rig.timer.slept()
        );
        assert_eq!(rig.engine.seen().len(), 1, "{kind:?}/{code:?}");
    }
}

#[tokio::test]
async fn a_retry_after_on_a_later_429_still_wins_when_it_is_the_step_or_more_within_the_cap() {
    let (rig, result, _) = run(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", Some(45_000))),
        Step::refuse(http(429, "rate_limit_error", Some(60_000))),
        Step::reply(&["Hi."]),
    ])
    .await;
    result.unwrap();
    assert_eq!(
        rig.timer.slept(),
        ms(&[1_000, 2_000, 4_000, 8_000, 16_000, 45_000, 60_000]),
        "the sixth and seventh waits are the server's 45 s and 60 s, not the fixed 30 s step"
    );
    assert_eq!(rig.engine.seen().len(), 8);
}

#[tokio::test]
async fn a_short_retry_after_does_not_end_the_request_after_15_s_the_step_is_waited_past_the_fifth()
{
    let (rig, result, events) = run((0..16)
        .map(|_| Step::refuse(http(429, "rate_limit_error", Some(1_000))))
        .chain([Step::reply(&["never sent"])])
        .collect())
    .await;
    let error = result.unwrap_err();
    let RunError::RateLimited { gave_up, .. } = &error else {
        panic!("rate_limited: {error:?}");
    };
    assert_eq!(
        *gave_up,
        GaveUp::Exhausted {
            retries: 15,
            waited: Millis::new(305_000)
        },
        "the five retries the hint set, 1 s each, then ten of the step: 300 s of waiting past them"
    );
    let mut waits = vec![1_000; 5];
    waits.extend([30_000; 10]);
    assert_eq!(rig.timer.slept(), ms(&waits));
    assert_eq!(rig.engine.left(), 1, "no seventeenth request");
    assert_eq!(
        retries(&events).last().map(|row| (row.0, row.1, row.2)),
        Some((15, 15, 30_000))
    );
}

#[tokio::test]
async fn a_longer_429_wait_is_cut_at_once_by_the_token() {
    let cancel = CancellationToken::new();
    let timer = Arc::new(CancelOnSleep {
        at: 6,
        slept: AtomicUsize::new(0),
        token: cancel.clone(),
    });
    let rig = rig().timer(timer.clone()).build(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::reply(&["never sent"]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = within(session.prompt(UserInput::typed("Hi."), cancel))
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 1));
    assert_eq!(
        timer.slept.load(Ordering::SeqCst),
        6,
        "the sixth wait was asked for and cut"
    );
    assert_eq!(rig.engine.seen().len(), 6, "no seventh request went");
    assert_eq!(rig.engine.left(), 1);
}

#[tokio::test]
async fn a_429_is_waited_out_on_the_whole_schedule_and_the_fifth_retry_gets_through() {
    let (rig, result, events) = run(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::reply(&["Hi."]),
    ])
    .await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(
        rig.timer.slept(),
        ms(&[1_000, 2_000, 4_000, 8_000, 16_000]),
        "1, 2, 4, 8 and 16 s: 31 s in all"
    );
    assert_eq!(
        retries(&events)
            .iter()
            .map(|(attempt, of, ..)| (*attempt, *of))
            .collect::<Vec<_>>(),
        [(1, 15), (2, 15), (3, 15), (4, 15), (5, 15),]
    );
    assert_eq!(rig.engine.seen().len(), 6, "the request went six times");
    assert_eq!(rig.engine.left(), 0);
}

#[tokio::test]
async fn a_sixteenth_refusal_ends_the_run_rate_limited_and_writes_nothing_more() {
    let (rig, result, events) = run(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::reply(&["never sent"]),
    ])
    .await;
    let error = result.unwrap_err();
    let RunError::RateLimited {
        error: last,
        gave_up,
    } = &error
    else {
        panic!("rate_limited: {error:?}");
    };
    assert!(
        matches!(**last, EngineError::Http { status: 429, .. }),
        "{last:?}"
    );
    assert_eq!(
        *gave_up,
        GaveUp::Exhausted {
            retries: 15,
            waited: Millis::new(331_000)
        }
    );
    assert_eq!(
        rig.timer.slept(),
        ms(&[
            1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000, 30_000, 30_000, 30_000,
            30_000, 30_000, 30_000, 30_000
        ])
    );
    assert_eq!(rig.engine.left(), 1, "no seventeenth request");
    assert_eq!(
        error.to_string(),
        "rate_limited: the server answered 429 (type `rate_limit_error`): \"refused\" (after 15 retries over 331 s) — wait a while \
         and run again, or lower the number of requests the server takes at once"
    );
    let entries = rig.entries(rig.store.list().await.unwrap()[0]).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user"],
        "no entry for any attempt"
    );
    let Some(Event::RunFailed { refusal }) = events.last() else {
        panic!("run_failed last: {events:?}");
    };
    assert_eq!(refusal.name(), Some("rate_limited"));
}

#[tokio::test]
async fn a_503_that_never_ends_is_engine_unavailable_and_a_529_is_rate_limited() {
    let (_, result, _) = run(refusals(6, || http(503, "unavailable", None))).await;
    let error = result.unwrap_err();
    assert!(
        matches!(
            &error,
            RunError::EngineUnavailable {
                gave_up: GaveUp::Exhausted { retries: 5, .. },
                ..
            }
        ),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .starts_with("engine_unavailable: the server answered 503 (type `unavailable`)"),
        "{error}"
    );
    let (_, result, _) = run(refusals(6, || http(529, "overloaded_error", None))).await;
    assert!(
        matches!(result, Err(RunError::RateLimited { .. })),
        "529 is the server limiting its clients"
    );
}

#[tokio::test]
async fn the_wait_is_spread_a_fifth_either_way_from_the_jitter_seat() {
    for (seat, waits) in [
        (FixedJitter::lowest(), [800, 1_600]),
        (FixedJitter::highest(), [1_200, 2_400]),
    ] {
        let rig = rig().jitter(Arc::new(seat)).build(vec![
            Step::refuse(http(429, "rate_limit_error", None)),
            Step::refuse(http(429, "rate_limit_error", None)),
            Step::reply(&["Hi."]),
        ]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        session
            .prompt(UserInput::typed("Hi."), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(rig.timer.slept(), ms(&waits));
    }
}

#[tokio::test]
async fn retry_after_in_seconds_is_waited_as_written_up_to_60_s_and_not_spread() {
    let rig = rig().jitter(Arc::new(FixedJitter::highest())).build(vec![
        Step::refuse(http(429, "rate_limit_error", Some(60_000))),
        Step::refuse(http(503, "unavailable", Some(2_000))),
        Step::refuse(http(429, "rate_limit_error", Some(0))),
        Step::reply(&["Hi."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(rig.timer.slept(), ms(&[60_000, 2_000, 0]));
}

#[tokio::test]
async fn retry_after_as_a_date_is_waited_until_that_instant_by_the_clock_seat() {
    let at = |ms_after: u64| Some(RetryAfter::At(UnixMillis::new(BASE + ms_after)));
    let (rig, result, _) = run(vec![
        Step::refuse(http_hint(429, "rate_limit_error", at(7_000))),
        Step::refuse(http_hint(429, "rate_limit_error", at(10_000))),
        Step::refuse(http_hint(503, "unavailable", at(1_000))),
        Step::reply(&["Hi."]),
    ])
    .await;
    result.unwrap();
    assert_eq!(rig.timer.slept(), ms(&[7_000, 3_000, 0]));
}

#[tokio::test]
async fn a_retry_after_over_the_cap_ends_the_run_and_says_how_long_the_server_asked() {
    for (hint, asked) in [
        (RetryAfter::Delay(Millis::new(61_000)), "61 s"),
        (RetryAfter::At(UnixMillis::new(BASE + 120_000)), "120 s"),
    ] {
        let (rig, result, _) = run(vec![
            Step::refuse(http_hint(429, "rate_limit_error", Some(hint))),
            Step::reply(&["never sent"]),
        ])
        .await;
        let error = result.unwrap_err();
        assert!(
            matches!(
                &error,
                RunError::RateLimited {
                    gave_up: GaveUp::Asked { retries: 0, .. },
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "rate_limited: the server answered 429 (type `rate_limit_error`): \"refused\" (it asked to wait {asked}, and a run \
                 waits at most 60 s) — run again after the {asked} it asked, or lower the number of requests the server \
                 takes at once"
            )
        );
        assert!(
            rig.timer.slept().is_empty(),
            "a wait over the cap is not waited"
        );
        assert_eq!(rig.engine.left(), 1);
    }
}

#[tokio::test]
async fn a_connect_failure_is_sent_again_once_the_run_was_answered_and_not_before() {
    let (first, result, _) = run(vec![Step::refuse(connect()), Step::reply(&["never sent"])]).await;
    assert!(
        matches!(result, Err(RunError::Engine(EngineError::Connect { .. }))),
        "{result:?}"
    );
    assert!(first.timer.slept().is_empty());
    assert_eq!(first.engine.left(), 1);

    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        Step::refuse(connect()),
        Step::refuse(connect()),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(UserInput::typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(rig.timer.slept(), ms(&[1_000, 2_000]));
    let events = drain(&mut events);
    assert_eq!(
        retries(&events)
            .iter()
            .map(|(attempt, of, after, cause, why)| (*attempt, *of, *after, *cause, why.as_str()))
            .collect::<Vec<_>>(),
        [
            (1, 5, 1_000, RetryCause::Connect, "connect"),
            (2, 5, 2_000, RetryCause::Connect, "connect")
        ]
    );
}

#[tokio::test]
async fn other_statuses_are_not_sent_again() {
    for status in [400, 401, 403, 404, 500, 501] {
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
async fn the_retried_request_is_byte_for_byte_the_first() {
    let (rig, result, _) = run(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(503, "unavailable", None)),
        Step::refuse(http(429, "rate_limit_error", Some(1_000))),
        Step::reply(&["Hi."]),
    ])
    .await;
    result.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 4);
    assert!(!seen[0].body.is_empty());
    for (n, request) in seen.iter().enumerate() {
        assert_eq!(
            request.body,
            seen[0].body,
            "attempt {}: the body as sent",
            n + 1
        );
        assert_eq!(request.digest, seen[0].digest, "attempt {}", n + 1);
    }
}

#[tokio::test]
async fn a_run_that_got_through_after_retries_journals_what_a_run_with_none_does() {
    let journal = |steps: Vec<Step>| async move {
        let rig = rig().timer(Arc::new(StillTimer)).build(steps);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        session
            .prompt(UserInput::typed("Hi."), CancellationToken::new())
            .await
            .unwrap();
        let entries = rig.entries(session.id()).await;
        (kinds(&entries), entries)
    };
    let (plain_kinds, plain) = journal(vec![Step::reply(&["Hi."])]).await;
    let (retried_kinds, retried) = journal(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::refuse(http(503, "unavailable", None)),
        Step::refuse(http(429, "rate_limit_error", Some(4_000))),
        Step::reply(&["Hi."]),
    ])
    .await;
    assert_eq!(plain_kinds, ["header", "user", "assistant"]);
    assert_eq!(retried_kinds, plain_kinds, "no entry for a refused attempt");
    assert_eq!(plain.len(), retried.len());
    for (plain, retried) in plain.iter().zip(&retried) {
        assert_eq!(
            (plain.id, plain.parent, plain.at, &plain.body),
            (retried.id, retried.parent, retried.at, &retried.body),
            "the same ids (the jitter seat draws none), the same parents, the same clock, the same bodies"
        );
    }
    assert!(matches!(&retried[2].body, EntryBody::Assistant(_)));
}

#[tokio::test]
async fn a_429_wait_is_cut_at_once_by_the_token_and_sends_nothing_more() {
    let rig = rig().timer(Arc::new(NeverTimer)).build(vec![
        Step::refuse(http(429, "rate_limit_error", None)),
        Step::reply(&["never sent"]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let cancel = CancellationToken::new();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(UserInput::typed("Hi."), cancel).await }
    });
    within(async {
        loop {
            if let Some(Event::Waiting {
                wait: Wait::Retry { .. },
                ..
            }) = events.next().await
            {
                break;
            }
        }
    })
    .await;
    cancel.cancel();
    let end = within(async { run.await.unwrap().unwrap() }).await;
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 1));
    assert_eq!(rig.engine.seen().len(), 1, "the retry was never sent");
    assert_eq!(rig.engine.left(), 1);
    let entries = rig.entries(session.id()).await;
    assert_eq!(kinds(&entries), ["header", "user"]);
}

// RE-PIN(2026-12-13): a rate limit the server sent as an `error` event after a delta arrived was not sent again ("a
// stream that began is never sent again"), so one overloaded-service frame ended a long run at that turn. It is sent
// again under the same bounded policy as a refused request, and what arrived is not journaled for the attempt that
// failed: nothing it held has run (a turn's calls run only from a journaled answer, design §6.2). FAIL-first: against
// the old policy this run ended `Err(StreamError)` with one request seen and no wait.
#[tokio::test]
async fn a_rate_limit_after_a_delta_arrived_is_sent_again() {
    let (rig, result, events) = run(vec![
        Step::reply(&["Par"]).ending(End::Error(server_error("rate_limit_error", "slow down"))),
        Step::reply(&["Hi."]),
    ])
    .await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.timer.slept(), ms(&[1_000]));
    assert_eq!(rig.engine.seen().len(), 2);
    let entries = rig.entries(rig.store.list().await.unwrap()[0]).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "assistant"],
        "the attempt that failed leaves no entry; the answer is the retry's"
    );
    let retried = retries(&events);
    assert_eq!(retried.len(), 1, "{retried:?}");
    assert_eq!(
        (retried[0].0, retried[0].1, retried[0].2),
        (1, 5, 1_000),
        "retry 1 of 5 after 1 s"
    );
    assert_eq!(
        retried[0].4, "stream_error",
        "the refusal's name is the stream's"
    );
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
    // RE-PIN(2026-12-11): this session holds one turn and the engine refused it, so a compaction has nothing before it
    // to summarize (`LastTurnAlone`); the advice named `/compact`-style compaction, which could not succeed. The next
    // step is the one the path allows. FAIL-first: the old text, "compact, or branch earlier", was this line's value.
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

fn overloaded() -> ServerError {
    ServerError {
        kind: None,
        code: Some("1305".to_owned()),
        message: "The service may be temporarily overloaded, please try again later".to_owned(),
    }
}

#[tokio::test]
async fn a_503_then_a_lost_connection_is_waited_for_and_not_ended_as_connect() {
    let (rig, result, events) = run(vec![
        Step::refuse(http(503, "unavailable", None)),
        Step::refuse(connect()),
        Step::reply(&["Hi."]),
    ])
    .await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.timer.slept(), ms(&[1_000, 2_000]));
    assert_eq!(
        retries(&events)
            .iter()
            .map(|retry| (retry.0, retry.3))
            .collect::<Vec<_>>(),
        [(1, RetryCause::Status(503)), (2, RetryCause::Connect)]
    );
}

#[tokio::test]
async fn an_unreadable_500_then_a_lost_connection_is_waited_for() {
    let mut limits = Limits::default();
    limits.retries.unreadable = Some(UnreadableMark::bloomery());
    let rig = rig().limits(limits).build(vec![
        Step::refuse(EngineError::Http {
            status: 500,
            error: server_error("server_error", "tool-call markup: no closing tag"),
            retry_after: None,
        }),
        Step::refuse(connect()),
        Step::reply(&["Hi."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(rig.timer.slept(), ms(&[1_000]));
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "refused", "user", "assistant"],
        "the refused answer, the context note the retry carries (a user entry), then the answer"
    );
}

#[tokio::test]
async fn an_overloaded_service_in_the_stream_is_sent_again_with_the_same_request() {
    let (rig, result, events) = run(vec![
        Step::reply(&["Par"]).ending(End::Error(overloaded())),
        Step::reply(&["Hi."]),
    ])
    .await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.timer.slept(), ms(&[1_000]));
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].digest, seen[1].digest, "an exact repeat");
    assert_eq!(seen[0].body, seen[1].body, "byte for byte");
    let at = |wanted: &dyn Fn(&Event) -> bool| events.iter().position(wanted);
    let par = at(&|event| matches!(event, Event::TextDelta { text } if &**text == "Par"));
    let retry = at(&|event| {
        matches!(
            event,
            Event::Waiting {
                wait: Wait::Retry { .. },
                ..
            }
        )
    });
    let hi = at(&|event| matches!(event, Event::TextDelta { text } if &**text == "Hi."));
    assert!(
        par < retry && retry < hi,
        "the discarded text, then the retry, then the answer: {par:?} {retry:?} {hi:?}"
    );
}

#[tokio::test]
async fn an_overloaded_service_that_never_recovers_ends_the_run_with_the_last_partial_journaled() {
    let (rig, result, events) = run((0..6)
        .map(|_| Step::reply(&["Par"]).ending(End::Error(overloaded())))
        .collect())
    .await;
    let Err(RunError::EngineUnavailable { error, gave_up }) = result else {
        panic!("the retries ran out: {result:?}");
    };
    assert!(
        matches!(*error, EngineError::StreamError { .. }),
        "{error:?}"
    );
    assert_eq!(gave_up.retries(), 5);
    assert_eq!(rig.timer.slept(), ms(&[1_000, 2_000, 4_000, 8_000, 16_000]));
    assert_eq!(retries(&events).len(), 5);
    let entries = rig.entries(rig.store.list().await.unwrap()[0]).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "partial"],
        "the last attempt's partial is the one journaled"
    );
}

#[tokio::test]
async fn a_request_sent_again_after_a_stream_error_never_runs_a_call_twice() {
    let dir = TempDir::new("stream-retry-calls");
    let approver = std::sync::Arc::new(tongs_core::tools::Scripted::new(vec![
        Ok(tongs_core::tools::Decision::AllowOnce),
        Ok(tongs_core::tools::Decision::AllowOnce),
    ]));
    let rig = rig().tools(approver as _).build(vec![
        Step::reply(&["Counting."]).call(
            "c1",
            "shell",
            &json!({"command": "echo one >> counter.txt"}),
        ),
        Step::reply(&["Again "])
            .call(
                "c2",
                "shell",
                &json!({"command": "echo two >> counter.txt"}),
            )
            .ending(End::Error(overloaded())),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("Count."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(
        dir.read("counter.txt").as_deref(),
        Some("one\n"),
        "the first turn's call ran once; the call the failed stream began never ran"
    );
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[1].digest, seen[2].digest,
        "turn 2 was sent again as it was, with turn 1's result in it"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries)
            .iter()
            .filter(|kind| **kind == "started")
            .count(),
        1,
        "one call was started in the run: {:?}",
        kinds(&entries)
    );
}

fn idle_limits() -> Limits {
    Limits {
        idle: Some(Millis::new(120_000)),
        ..Limits::default()
    }
}

#[tokio::test]
async fn a_stream_that_goes_silent_after_it_began_is_sent_again_after_the_idle_limit() {
    let rig = rig()
        .limits(idle_limits())
        .build(vec![Step::hang(&["Par"]), Step::reply(&["Hi."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = within(session.prompt(UserInput::typed("Hi."), CancellationToken::new()))
        .await
        .unwrap();
    let events = drain(&mut events);
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(
        rig.timer.slept(),
        ms(&[120_000, 1_000]),
        "the silence for the limit, then the retry's first wait"
    );
    let retried = retries(&events);
    assert_eq!(retried.len(), 1, "{retried:?}");
    assert_eq!(
        (retried[0].0, retried[0].1, retried[0].2, retried[0].3),
        (1, 5, 1_000, RetryCause::Stream)
    );
    assert_eq!(retried[0].4, "stream_stalled");
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].digest, seen[1].digest, "an exact repeat");
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "assistant"],
        "the attempt that went silent leaves no entry"
    );
}

#[tokio::test]
async fn a_server_that_goes_silent_every_time_ends_the_run_unavailable_after_the_schedule() {
    let rig = rig()
        .limits(idle_limits())
        .build((0..6).map(|_| Step::hang(&["Par"])).collect());
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let result = within(session.prompt(UserInput::typed("Hi."), CancellationToken::new())).await;
    let Err(RunError::EngineUnavailable { error, gave_up }) = result else {
        panic!("the retries ran out: {result:?}");
    };
    assert!(
        matches!(*error, EngineError::StreamStalled { idle, .. } if idle == Millis::new(120_000)),
        "{error:?}"
    );
    assert_eq!(gave_up.retries(), 5);
    assert_eq!(
        rig.timer.slept(),
        ms(&[
            120_000, 1_000, 120_000, 2_000, 120_000, 4_000, 120_000, 8_000, 120_000, 16_000,
            120_000
        ])
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(kinds(&entries), ["header", "user", "partial"]);
    assert!(
        entries.iter().any(|entry| matches!(
            &entry.body,
            EntryBody::Partial(partial)
                if matches!(partial.ended, tongs_core::entry::Ended::Stalled { .. })
        )),
        "the journal says why it ended"
    );
}

#[tokio::test]
async fn before_its_first_delta_a_stream_is_not_under_the_idle_limit() {
    let rig = rig().limits(idle_limits()).build(vec![Step::hang(&[])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let cancel = CancellationToken::new();
    let stopper = cancel.clone();
    let (result, ()) = tokio::join!(
        within(session.prompt(UserInput::typed("Hi."), cancel)),
        async move {
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            stopper.cancel();
        }
    );
    let end = result.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::Cancelled, 1),
        "the token ended it"
    );
    assert!(
        rig.timer.slept().is_empty(),
        "no idle wait was asked for before a delta: {:?}",
        rig.timer.slept()
    );
    assert_eq!(rig.engine.seen().len(), 1, "and nothing was sent again");
}

#[tokio::test]
async fn under_a_time_limit_a_429_is_asked_again_past_the_fifteenth_retry_and_the_answer_is_taken()
{
    let mut steps = refusals(20, || http(429, "rate_limit_error", None));
    steps.push(Step::reply(&["Hi."]));
    let (rig, result, events) = run_by(1_180_000, steps).await;
    let end = result.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(
        rig.timer.slept().last(),
        Some(&Millis::new(30_000)),
        "the step is the same past the old bound"
    );
    let told = retries(&events);
    assert_eq!(
        told.iter().map(|row| row.0).collect::<Vec<_>>(),
        (1..=20).collect::<Vec<_>>(),
        "every try past the first is an event with its own number"
    );
    assert_eq!(
        told.iter().map(|row| row.1).collect::<Vec<_>>(),
        [42; 20],
        "the count is what fits before the limit: five, then 37 steps"
    );
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 21);
    assert!(
        seen.iter().all(|request| request.digest == seen[0].digest),
        "the request is the same each time"
    );
    let entries = rig.entries(rig.store.list().await.unwrap()[0]).await;
    assert_eq!(
        kinds(&entries),
        ["header", "note", "user", "assistant"],
        "no attempt is journaled"
    );
}

#[tokio::test]
async fn a_429_that_lasts_to_the_time_limit_ends_the_run_before_it_with_the_tries_it_made() {
    let (rig, result, events) = run_by(
        1_180_000,
        refusals(60, || http(429, "rate_limit_error", None)),
    )
    .await;
    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        "rate_limited: the server answered 429 (type `rate_limit_error`): \"refused\" (after 42 retries over 1141 s, this \
         run has 39 s of its time limit left, too little for another retry) — wait a while and run again, or lower the \
         number of requests the server takes at once"
    );
    assert_eq!(rig.engine.seen().len(), 43);
    assert_eq!(retries(&events).len(), 42);
}

#[tokio::test]
async fn a_retry_after_past_the_time_limit_ends_the_run_at_once_and_says_so() {
    for status in [429, 503] {
        let (rig, result, _) = run_by(
            40_000,
            vec![
                Step::refuse(http(status, "rate_limit_error", Some(50_000))),
                Step::reply(&["never sent"]),
            ],
        )
        .await;
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains(
                "(it asked to wait 50 s, and this run has 40 s of its time limit left) — run again after the 50 s it asked"
            ),
            "{error}"
        );
        assert!(rig.timer.slept().is_empty());
        assert_eq!(rig.engine.left(), 1);
    }
}

#[tokio::test]
async fn a_short_time_limit_still_gets_the_retries_that_fit_in_it() {
    let (rig, result, _) = run_by(
        10_000,
        vec![
            Step::refuse(http(429, "rate_limit_error", None)),
            Step::refuse(http(429, "rate_limit_error", None)),
            Step::reply(&["Hi."]),
        ],
    )
    .await;
    assert_eq!(result.unwrap().stop, Stop::EndTurn);
    assert_eq!(rig.timer.slept(), ms(&[1_000, 2_000]));
}
