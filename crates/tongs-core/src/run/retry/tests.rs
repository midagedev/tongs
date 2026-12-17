use super::*;
use crate::engine::Answer;
use crate::run::jitter::FixedJitter;
use crate::units::Tokens;

const NOW: UnixMillis = UnixMillis::new(1_796_774_400_000);

fn sent(kind: Option<&str>, message: &str) -> ServerError {
    ServerError {
        kind: kind.map(str::to_owned),
        code: None,
        message: message.to_owned(),
    }
}

fn http(status: u16, hint: Option<RetryAfter>) -> EngineError {
    EngineError::Http {
        status,
        error: sent(None, "refused"),
        retry_after: hint,
    }
}

fn delay(ms: u64) -> RetryAfter {
    RetryAfter::Delay(Millis::new(ms))
}

fn date(ms_from_now: i64) -> RetryAfter {
    let at = NOW.get().saturating_add_signed(ms_from_now);
    RetryAfter::At(UnixMillis::new(at))
}

fn tries(retried: u32) -> Tries {
    (0..retried).fold(Tries::NONE, |tries, _| tries.then(Millis::new(1_000)))
}

fn decide(error: &EngineError, tries: Tries, earlier: Earlier) -> Next {
    next(
        error,
        tries,
        earlier,
        NOW,
        None,
        &FixedJitter::middle(),
        &Retries::default(),
    )
}

fn retry(after: u64, status: u16) -> Next {
    Next::Retry {
        after: Millis::new(after),
        cause: RetryCause::Status(status),
        of: if status == 429 { 15 } else { 5 },
    }
}

fn exhausted(retries: u32) -> Next {
    Next::GiveUp(GaveUp::Exhausted {
        retries,
        waited: Millis::new(u64::from(retries) * 1_000),
    })
}

fn asked(ms: u64, retries: u32) -> Next {
    Next::GiveUp(GaveUp::Asked {
        asked: Millis::new(ms),
        cap: Millis::new(60_000),
        retries,
        waited: Millis::new(u64::from(retries) * 1_000),
    })
}

#[test]
fn a_refusal_before_any_stream_is_waited_out_on_the_schedule_and_then_given_up() {
    let schedule = [1_000, 2_000, 4_000, 8_000, 16_000];
    for status in [502, 503, 504, 529] {
        for (made, wait) in schedule.into_iter().enumerate() {
            let retried = u32::try_from(made).unwrap_or(u32::MAX);
            assert_eq!(
                decide(&http(status, None), tries(retried), Earlier::NoAnswer),
                retry(wait, status),
                "a {status} after {made} retries waits {wait} ms: the schedule is 1, 2, 4, 8, 16 s"
            );
        }
        assert_eq!(
            decide(&http(status, None), tries(5), Earlier::NoAnswer),
            exhausted(5),
            "a {status} after the 5 retries the rule allows is given up on, with what it spent"
        );
    }
    for (made, wait) in schedule.into_iter().enumerate() {
        let retried = u32::try_from(made).unwrap_or(u32::MAX);
        assert_eq!(
            decide(&http(429, None), tries(retried), Earlier::NoAnswer),
            retry(wait, 429),
            "a 429 after {made} retries waits {wait} ms: the schedule is 1, 2, 4, 8, 16 s"
        );
    }
    assert_eq!(
        decide(&http(429, None), tries(5), Earlier::NoAnswer),
        retry(30_000, 429),
        "a 429 after the 5 waits waits the fixed 30 s step"
    );
    assert_eq!(
        decide(&http(429, None), tries(15), Earlier::NoAnswer),
        exhausted(15),
        "a 429 after 15 retries is given up on, with what it spent"
    );
}

#[test]
fn a_retry_after_is_waited_as_written_up_to_the_cap() {
    let cases = [
        ("2 s", Some(delay(2_000)), 2_000),
        ("0 s: the server says now", Some(delay(0)), 0),
        ("exactly the cap", Some(delay(60_000)), 60_000),
        ("a date 7 s ahead", Some(date(7_000)), 7_000),
        ("a date that has passed", Some(date(-1_000)), 0),
        ("a date exactly the cap ahead", Some(date(60_000)), 60_000),
    ];
    for (name, hint, wait) in cases {
        assert_eq!(
            decide(&http(429, hint), tries(3), Earlier::NoAnswer),
            retry(wait, 429),
            "{name}: waited as the server wrote it, not the schedule's 8 s for the fourth retry"
        );
    }
}

#[test]
fn a_retry_after_over_the_cap_is_not_waited_and_says_how_long_it_asked() {
    let cases = [
        ("60 001 ms", Some(delay(60_001)), 60_001),
        ("an hour", Some(delay(3_600_000)), 3_600_000),
        ("a date two minutes ahead", Some(date(120_000)), 120_000),
        ("the longest delay", Some(delay(u64::MAX)), u64::MAX),
    ];
    for (name, hint, ms) in cases {
        assert_eq!(
            decide(&http(429, hint), tries(1), Earlier::NoAnswer),
            asked(ms, 1),
            "{name}: the run ends with the named failure and does not wait the cap and ask again"
        );
    }
    assert_eq!(
        decide(&http(429, Some(delay(90_000))), tries(5), Earlier::NoAnswer),
        asked(90_000, 5),
        "with no retry left too, what the server asked is what the failure says"
    );
}

#[test]
fn a_retry_after_that_fits_the_cap_still_spends_a_retry() {
    assert_eq!(
        decide(&http(503, Some(delay(1_000))), tries(5), Earlier::NoAnswer),
        exhausted(5),
        "the server's wait does not give a sixth retry"
    );
}

#[test]
fn a_hint_shorter_than_the_step_waits_the_step_once_the_schedule_is_spent() {
    let cases = [
        ("1 s", Some(delay(1_000))),
        ("0 s: the server says now", Some(delay(0))),
        ("one ms under the step", Some(delay(29_999))),
        ("a date that has passed", Some(date(-1_000))),
        ("a date 5 s ahead", Some(date(5_000))),
    ];
    for (name, hint) in cases {
        for made in [5, 9, 14] {
            assert_eq!(
                decide(&http(429, hint), tries(made), Earlier::NoAnswer),
                retry(30_000, 429),
                "{name} after {made} retries: the ten retries past the schedule wait the 30 s step, so they cover 300 s"
            );
        }
    }
}

#[test]
fn a_hint_of_the_step_or_more_wins_as_written_after_the_schedule_and_the_first_five_keep_any_hint()
{
    let cases = [
        ("the step", Some(delay(30_000)), 30_000),
        ("45 s", Some(delay(45_000)), 45_000),
        ("exactly the cap", Some(delay(60_000)), 60_000),
        ("a date 40 s ahead", Some(date(40_000)), 40_000),
    ];
    for (name, hint, wait) in cases {
        assert_eq!(
            decide(&http(429, hint), tries(7), Earlier::NoAnswer),
            retry(wait, 429),
            "{name} after 7 retries: waited as the server wrote it"
        );
    }
    for made in 0..5 {
        assert_eq!(
            decide(
                &http(429, Some(delay(1_000))),
                tries(made),
                Earlier::NoAnswer
            ),
            retry(1_000, 429),
            "a 1 s hint after {made} retries: the schedule's own five keep the hint as written"
        );
    }
    assert_eq!(
        decide(&http(429, Some(delay(61_000))), tries(7), Earlier::NoAnswer),
        asked(61_000, 7),
        "a hint over the cap ends the request in this phase too"
    );
}

#[test]
fn the_summary_rule_keeps_the_schedules_five_for_a_429() {
    let rule = Retries::default().summary();
    let summary = |made| {
        next(
            &http(429, None),
            tries(made),
            Earlier::NoAnswer,
            NOW,
            None,
            &FixedJitter::middle(),
            &rule,
        )
    };
    assert_eq!(
        summary(4),
        Next::Retry {
            after: Millis::new(16_000),
            cause: RetryCause::Status(429),
            of: 5,
        },
        "the summary's fifth retry is the schedule's last wait, counted of five"
    );
    assert_eq!(summary(5), exhausted(5));
    assert_eq!(
        decide(&http(429, None), tries(5), Earlier::NoAnswer),
        retry(30_000, 429),
        "the rule of a turn goes on past the five"
    );
}

#[test]
fn a_429_that_names_a_spent_quota_is_not_retried_and_any_other_429_is() {
    let body = |kind: Option<&str>, code: Option<&str>| EngineError::Http {
        status: 429,
        error: ServerError {
            kind: kind.map(str::to_owned),
            code: code.map(str::to_owned),
            message: "refused".to_owned(),
        },
        retry_after: Some(delay(1_000)),
    };
    for (name, error) in [
        ("z.ai code 1309", body(None, Some("1309"))),
        (
            "type insufficient_quota",
            body(Some("insufficient_quota"), None),
        ),
        (
            "code insufficient_quota",
            body(None, Some("insufficient_quota")),
        ),
    ] {
        assert_eq!(
            decide(&error, Tries::NONE, Earlier::NoAnswer),
            Next::Fail,
            "{name}: waiting cannot help, with a hint too"
        );
    }
    for (name, error) in [
        ("a type of a rate", body(Some("rate_limit_error"), None)),
        ("a code nobody read", body(None, Some("9999"))),
        ("no type and no code", body(None, None)),
    ] {
        assert_eq!(
            decide(&error, Tries::NONE, Earlier::NoAnswer),
            retry(1_000, 429),
            "{name} counts as a request-rate limit"
        );
    }
    let overloaded = EngineError::Http {
        status: 503,
        error: ServerError {
            code: Some("1309".to_owned()),
            ..sent(None, "busy")
        },
        retry_after: None,
    };
    assert_eq!(
        decide(&overloaded, Tries::NONE, Earlier::NoAnswer),
        retry(1_000, 503),
        "the table is read for a 429 only"
    );
}

#[test]
fn a_connect_failure_is_retried_only_once_the_run_was_answered() {
    let refused = EngineError::Connect {
        url: "http://x/v1/chat/completions".to_owned(),
        detail: "connection refused".to_owned(),
    };
    assert_eq!(
        decide(&refused, Tries::NONE, Earlier::NoAnswer),
        Next::Fail,
        "a server that never answered is not there: waiting does not change it, and the run says so at once"
    );
    assert_eq!(
        decide(&refused, Tries::NONE, Earlier::Answered),
        Next::Retry {
            after: Millis::new(1_000),
            cause: RetryCause::Connect,
            of: 5,
        },
        "a server that answered and went away may be back"
    );
    assert_eq!(
        decide(&refused, tries(5), Earlier::Answered),
        exhausted(5),
        "and it is given up on after the same five retries"
    );
}

#[test]
fn every_other_failure_ends_the_run_at_once() {
    let partial = || {
        Box::new(Answer {
            text: "Par".to_owned(),
            ..Answer::default()
        })
    };
    let cases = [
        ("400", http(400, None)),
        ("401", http(401, None)),
        ("403", http(403, None)),
        ("404", http(404, None)),
        ("500", http(500, None)),
        ("501", http(501, None)),
        // RE-PIN(2026-12-13): the two cases that stood here, a `rate_limit_error` the stream reported after a delta and
        // before any, ended the run at once ("nothing a stream began on is retried"), so one overloaded-service frame
        // ended a long run. They are retried now, under the same rule as a refused request (the next test). The reason:
        // a turn's calls run only from a journaled answer, so a stream's retry repeats a request, never a call.
        // FAIL-first: against the old policy `decide` answered `Next::Fail` for each of them in the next test.
        (
            "an in-stream error that names nothing transient",
            EngineError::StreamError {
                error: sent(Some("server_error"), "boom"),
                partial: partial(),
            },
        ),
        (
            "a stream cut",
            EngineError::StreamCut { partial: partial() },
        ),
        (
            "no first token",
            EngineError::FirstTokenTimeout {
                waited: Millis::new(30_000),
            },
        ),
        ("a cancel", EngineError::Cancelled { partial: partial() }),
        (
            "bytes that are not the protocol",
            EngineError::Malformed {
                what: "x".to_owned(),
                partial: partial(),
            },
        ),
    ];
    for (name, error) in cases {
        for earlier in [Earlier::NoAnswer, Earlier::Answered] {
            assert_eq!(
                decide(&error, Tries::NONE, earlier),
                Next::Fail,
                "{name} ({earlier:?}) is not retried: only a refusal before any stream began is"
            );
        }
    }
}

#[test]
fn a_full_context_and_an_unreadable_call_keep_their_own_handling() {
    let full = EngineError::Http {
        status: 400,
        error: sent(Some(CONTEXT_FULL), "too long"),
        retry_after: None,
    };
    assert_eq!(
        decide(&full, Tries::NONE, Earlier::NoAnswer),
        Next::ContextFull(TooLong {
            error: sent(Some(CONTEXT_FULL), "too long"),
            request: None,
            window: None,
        }),
        "a 400 of the context type is the context being full"
    );
    let named = EngineError::ContextFull(TooLong {
        error: sent(Some(CONTEXT_FULL), "too long"),
        request: Some(Tokens::new(5_210)),
        window: Some(Tokens::new(4_096)),
    });
    assert_eq!(
        decide(&named, Tries::NONE, Earlier::NoAnswer),
        Next::ContextFull(TooLong {
            error: sent(Some(CONTEXT_FULL), "too long"),
            request: Some(Tokens::new(5_210)),
            window: Some(Tokens::new(4_096)),
        }),
        "the server's own numbers travel with the full context"
    );
    let markup = || sent(Some("server_error"), "tool-call markup: unbalanced");
    let unreadable = EngineError::Http {
        status: 500,
        error: markup(),
        retry_after: None,
    };
    let rule = Retries {
        unreadable: Some(UnreadableMark::bloomery()),
        ..Retries::default()
    };
    assert_eq!(
        next(
            &unreadable,
            Tries::NONE,
            Earlier::NoAnswer,
            NOW,
            None,
            &FixedJitter::middle(),
            &rule
        ),
        Next::Unreadable(markup()),
        "a 500 the engine's mark names is an unreadable call"
    );
    assert_eq!(
        decide(&unreadable, Tries::NONE, Earlier::NoAnswer),
        Next::Fail,
        "with no mark the baseline classifier does not know the row"
    );
}

#[test]
fn the_spread_moves_a_scheduled_wait_by_a_fifth_either_way_and_never_a_retry_after() {
    let refused = http(429, None);
    for (name, seat, first, fifth) in [
        ("lowest", FixedJitter::lowest(), 800, 12_800),
        ("middle", FixedJitter::middle(), 1_000, 16_000),
        ("highest", FixedJitter::highest(), 1_200, 19_200),
    ] {
        for (made, want) in [(0, first), (4, fifth)] {
            assert_eq!(
                next(
                    &refused,
                    tries(made),
                    Earlier::NoAnswer,
                    NOW,
                    None,
                    &seat,
                    &Retries::default()
                ),
                retry(want, 429),
                "{name} draw, {made} retries made: 0.8, 1 and 1.2 times the schedule"
            );
        }
    }
    assert_eq!(
        next(
            &http(429, Some(delay(5_000))),
            Tries::NONE,
            Earlier::NoAnswer,
            NOW,
            None,
            &FixedJitter::highest(),
            &Retries::default()
        ),
        retry(5_000, 429),
        "the server's own wait is not spread"
    );
}

#[test]
fn a_rule_with_no_spread_waits_the_schedule_and_one_with_too_much_is_held_to_the_whole_wait() {
    let rule = |spread_permille| Retries {
        spread_permille,
        ..Retries::default()
    };
    let wait = |spread_permille, seat: FixedJitter| {
        next(
            &http(503, None),
            Tries::NONE,
            Earlier::NoAnswer,
            NOW,
            None,
            &seat,
            &rule(spread_permille),
        )
    };
    assert_eq!(
        wait(0, FixedJitter::highest()),
        retry(1_000, 503),
        "no spread, no move, whatever the seat draws"
    );
    assert_eq!(
        wait(5_000, FixedJitter::lowest()),
        retry(0, 503),
        "a spread past 1000 is 1000: the lowest draw is no wait, never a negative one"
    );
    assert_eq!(
        wait(5_000, FixedJitter::highest()),
        retry(2_000, 503),
        "and the highest is twice the schedule"
    );
}

#[test]
fn a_rule_with_no_waits_gives_up_at_once() {
    let rule = Retries {
        after: Vec::new(),
        ..Retries::default()
    };
    assert_eq!(
        next(
            &http(429, None),
            Tries::NONE,
            Earlier::NoAnswer,
            NOW,
            None,
            &FixedJitter::middle(),
            &rule
        ),
        exhausted(0),
        "a host that wants no retries gets the named failure with none made"
    );
}

fn framed(kind: Option<&str>, code: Option<&str>) -> EngineError {
    EngineError::StreamError {
        error: ServerError {
            kind: kind.map(str::to_owned),
            code: code.map(str::to_owned),
            message: "The service may be temporarily overloaded".to_owned(),
        },
        partial: Box::new(Answer {
            text: "Par".to_owned(),
            ..Answer::default()
        }),
    }
}

fn stream_retry(after: u64) -> Next {
    Next::Retry {
        after: Millis::new(after),
        cause: RetryCause::Stream,
        of: 5,
    }
}

#[test]
fn a_stream_that_failed_for_load_is_waited_out_on_the_schedule_like_a_refused_request() {
    let schedule = [1_000, 2_000, 4_000, 8_000, 16_000];
    let transient = [
        framed(None, Some("1305")),
        framed(None, Some("429")),
        framed(None, Some("503")),
        framed(Some("rate_limit_error"), None),
        framed(Some("overloaded_error"), None),
        EngineError::StreamStalled {
            idle: Millis::new(120_000),
            partial: Box::default(),
        },
    ];
    for error in &transient {
        for (made, wait) in schedule.into_iter().enumerate() {
            let retried = u32::try_from(made).unwrap_or(u32::MAX);
            assert_eq!(
                decide(error, tries(retried), Earlier::Answered),
                stream_retry(wait),
                "{error:?}: retry {}",
                made + 1
            );
        }
        assert_eq!(
            decide(error, tries(5), Earlier::Answered),
            exhausted(5),
            "{error:?}: a sixth failure is the end"
        );
    }
}

#[test]
fn a_stream_error_that_names_no_load_and_a_cut_end_the_run_as_they_always_did() {
    for error in [
        framed(Some("server_error"), None),
        framed(Some("invalid_request_error"), Some("400")),
        framed(None, Some("1308")),
        framed(None, None),
        EngineError::StreamCut {
            partial: Box::default(),
        },
    ] {
        assert_eq!(
            decide(&error, Tries::NONE, Earlier::Answered),
            Next::Fail,
            "{error:?}"
        );
    }
}

#[test]
fn an_unreadable_call_in_the_stream_is_the_unreadable_rows_even_when_its_code_names_load() {
    let rule = Retries {
        unreadable: Some(UnreadableMark::bloomery()),
        ..Retries::default()
    };
    let error = EngineError::StreamError {
        error: ServerError {
            kind: Some("server_error".to_owned()),
            code: Some("503".to_owned()),
            message: "tool-call markup: no closing tag".to_owned(),
        },
        partial: Box::default(),
    };
    assert!(
        matches!(
            next(
                &error,
                Tries::NONE,
                Earlier::Answered,
                NOW,
                None,
                &FixedJitter::middle(),
                &rule
            ),
            Next::Unreadable(_)
        ),
        "the mark is read before the code"
    );
}

#[test]
fn what_an_attempt_that_failed_says_of_whether_the_server_has_spoken() {
    use Earlier::{Answered, NoAnswer};
    let connect = || EngineError::Connect {
        url: "u".to_owned(),
        detail: "refused".to_owned(),
    };
    let cases = [
        ("an HTTP answer", http(503, None), Answered),
        (
            "an in-stream error",
            framed(Some("server_error"), None),
            Answered,
        ),
        (
            "a cut",
            EngineError::StreamCut {
                partial: Box::default(),
            },
            Answered,
        ),
        (
            "a stall",
            EngineError::StreamStalled {
                idle: Millis::new(1),
                partial: Box::default(),
            },
            Answered,
        ),
        (
            "bytes that are not the protocol",
            EngineError::Malformed {
                what: "x".to_owned(),
                partial: Box::default(),
            },
            Answered,
        ),
        ("no connection", connect(), NoAnswer),
        (
            "no first token",
            EngineError::FirstTokenTimeout {
                waited: Millis::new(1),
            },
            NoAnswer,
        ),
        (
            "a cancel",
            EngineError::Cancelled {
                partial: Box::default(),
            },
            NoAnswer,
        ),
    ];
    for (name, error, want) in cases {
        assert_eq!(NoAnswer.after_error(&error), want, "{name}, from no answer");
        assert_eq!(
            Answered.after_error(&error),
            Answered,
            "{name}, once answered: the server never un-speaks"
        );
    }
}

fn by_the_end(error: &EngineError, made: u32, left: u64) -> Next {
    next(
        error,
        tries(made),
        Earlier::Answered,
        NOW,
        Some(Deadline::counted_from(NOW, Millis::new(left))),
        &FixedJitter::middle(),
        &Retries::default(),
    )
}

fn out_of_time(asked: Option<u64>, left: u64, retries: u32) -> Next {
    Next::GiveUp(GaveUp::OutOfTime {
        asked: asked.map(Millis::new),
        left: Millis::new(left),
        retries,
        waited: Millis::new(u64::from(retries) * 1_000),
    })
}

fn retry_of(after: u64, of: u32) -> Next {
    Next::Retry {
        after: Millis::new(after),
        cause: RetryCause::Status(429),
        of,
    }
}

#[test]
fn under_a_time_limit_a_429_goes_on_past_the_fifteenth_retry_while_a_wait_and_a_step_fit() {
    let refused = http(429, None);
    assert_eq!(
        by_the_end(&refused, 15, 697_000),
        retry_of(30_000, 37),
        "697 s left: 22 more steps of 30 s fit and leave 30 s or more"
    );
    assert_eq!(by_the_end(&refused, 36, 60_001), retry_of(30_000, 37));
    assert_eq!(
        by_the_end(&refused, 37, 60_000),
        out_of_time(None, 60_000, 37),
        "a wait that would leave no more than the step is not begun"
    );
}

#[test]
fn the_retries_of_the_old_bound_need_only_a_wait_that_ends_before_the_limit() {
    for status in [429, 503] {
        assert!(
            matches!(by_the_end(&http(status, None), 4, 16_001), Next::Retry { after, .. } if after == Millis::new(16_000)),
            "a {status}: a short limit loses no retry to the time kept back"
        );
        assert_eq!(
            by_the_end(&http(status, None), 4, 16_000),
            out_of_time(None, 16_000, 4),
            "a {status}: a wait that ends at the limit or after it is not begun"
        );
    }
    assert_eq!(
        by_the_end(&http(429, None), 14, 30_001),
        retry_of(30_000, 15)
    );
    assert_eq!(
        by_the_end(&http(429, None), 14, 30_000),
        out_of_time(None, 30_000, 14)
    );
}

#[test]
fn under_a_time_limit_a_429s_retry_after_is_bounded_by_the_time_left_and_not_by_the_cap() {
    let hinted = |ms| http(429, Some(delay(ms)));
    for made in [0, 20] {
        assert!(
            matches!(by_the_end(&hinted(90_000), made, 600_000), Next::Retry { after, .. } if after == Millis::new(90_000)),
            "after {made} retries: 90 s of the 600 s left is waited as written"
        );
        assert_eq!(
            by_the_end(&hinted(700_000), made, 600_000),
            out_of_time(Some(700_000), 600_000, made),
            "after {made} retries: a wait past the limit ends the request at once and says what was asked"
        );
    }
    assert_eq!(
        by_the_end(&hinted(569_999), 0, 600_000),
        retry_of(569_999, 5),
        "the count is what fits after this wait: four more of the schedule in 30 s"
    );
    assert_eq!(
        by_the_end(&hinted(570_000), 0, 600_000),
        out_of_time(Some(570_000), 600_000, 0),
        "a wait over the cap leaves more than the step for the answer, whichever retry it is"
    );
    assert_eq!(
        by_the_end(&http(503, Some(delay(61_000))), 0, 600_000),
        asked(61_000, 0),
        "any other status keeps the cap"
    );
    assert_eq!(
        by_the_end(&hinted(1_000), 20, 600_000),
        retry_of(30_000, 38),
        "a short hint past the fifth retry still waits the step"
    );
}

#[test]
fn under_a_time_limit_the_other_errors_keep_the_five_and_a_spent_quota_is_not_retried() {
    let overloaded = EngineError::StreamError {
        error: ServerError {
            kind: None,
            code: Some("429".to_owned()),
            message: "busy".to_owned(),
        },
        partial: Box::default(),
    };
    let lost = EngineError::Connect {
        url: "u".to_owned(),
        detail: "refused".to_owned(),
    };
    for error in [
        http(502, None),
        http(503, None),
        http(504, None),
        http(529, None),
        overloaded,
        lost,
    ] {
        assert!(
            matches!(by_the_end(&error, 4, 3_600_000), Next::Retry { of: 5, .. }),
            "{error:?}"
        );
        assert_eq!(by_the_end(&error, 5, 3_600_000), exhausted(5), "{error:?}");
    }
    let spent = EngineError::Http {
        status: 429,
        error: ServerError {
            kind: None,
            code: Some("1309".to_owned()),
            message: "expired".to_owned(),
        },
        retry_after: None,
    };
    assert_eq!(by_the_end(&spent, 0, 3_600_000), Next::Fail);
}

#[test]
fn the_count_a_retry_names_is_never_under_its_own_number_and_the_last_try_leaves_a_step() {
    for seat in [
        FixedJitter::lowest(),
        FixedJitter::middle(),
        FixedJitter::highest(),
    ] {
        for (limit, hint) in [
            (5_000, None),
            (45_000, None),
            (1_180_000, None),
            (1_180_000, Some(delay(0))),
            (1_180_000, Some(delay(50_000))),
        ] {
            let deadline = Deadline::counted_from(NOW, Millis::new(limit));
            let mut tries = Tries::NONE;
            let gave_up = loop {
                let now = UnixMillis::new(NOW.get() + tries.waited.get());
                match next(
                    &http(429, hint),
                    tries,
                    Earlier::Answered,
                    now,
                    Some(deadline),
                    &seat,
                    &Retries::default(),
                ) {
                    Next::Retry { after, of, .. } => {
                        tries = tries.then(after);
                        assert!(tries.retried <= of, "{} of {of}", tries.retried);
                    }
                    Next::GiveUp(gave_up) => break gave_up,
                    other @ (Next::ContextFull(_) | Next::Unreadable(_) | Next::Fail) => {
                        panic!("{other:?}")
                    }
                }
            };
            assert!(matches!(gave_up, GaveUp::OutOfTime { .. }), "{gave_up:?}");
            assert_eq!(
                (gave_up.retries(), gave_up.waited()),
                (tries.retried, tries.waited)
            );
            let left = limit - tries.waited.get();
            assert!(left > 0, "every wait ended before the limit");
            if tries.retried > 15 {
                assert!(left > 30_000, "{left} ms left for an answer");
            }
        }
    }
}
