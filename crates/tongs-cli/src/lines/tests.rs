//! The outcome line: every field, with and without counts, for each way a turn ends.

use tongs_core::engine::ServerError;
use tongs_core::entry::Ended;
use tongs_core::events::TurnEnd;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::units::{Millis, Tokens};

use super::{end, outcome};

fn t(count: u64) -> Tokens {
    Tokens::new(count)
}

fn reported(prompt: u64, cached: u64) -> Usage {
    Usage {
        reused: Reused::Reported {
            prompt: t(prompt),
            cached: t(cached),
        },
        completion: Some(t(9)),
    }
}

fn answered(finish: &str) -> TurnEnd {
    TurnEnd::Answered {
        finish: Some(finish.to_owned()),
    }
}

fn partial(ended: Ended) -> TurnEnd {
    TurnEnd::Partial { ended }
}

#[test]
fn a_met_turn_has_every_field() {
    let verdict = Verdict::Met {
        floor: t(70),
        cached: t(75),
    };
    assert_eq!(
        outcome(
            2,
            &reported(80, 75),
            Some(t(5)),
            &verdict,
            &answered("stop")
        ),
        "2 80 75 5 70 met stop",
        "turn prompt cached reread floor verdict end"
    );
}

#[test]
fn a_turn_with_no_fact_has_no_floor_and_a_turn_with_no_counts_has_dashes() {
    let usage = reported(30, 0);
    assert_eq!(
        outcome(1, &usage, Some(t(30)), &Verdict::NoFloor, &answered("stop")),
        "1 30 0 30 - no_floor stop",
        "counts, no floor"
    );
    let none = Usage {
        reused: Reused::NotReported,
        completion: None,
    };
    assert_eq!(
        outcome(
            3,
            &none,
            None,
            &Verdict::NotReported,
            &partial(Ended::Cancelled)
        ),
        "3 - - - - not_reported cancelled",
        "no counts at all"
    );
}

#[test]
fn the_verdicts_that_carry_a_floor_print_it() {
    let cases = [
        (
            Verdict::Missed {
                floor: t(9),
                cached: t(3),
            },
            "missed",
        ),
        (
            Verdict::Unknown {
                floor: t(9),
                cached: t(3),
            },
            "unknown",
        ),
        (
            Verdict::Displaced {
                floor: t(9),
                cached: t(3),
                why: "cache_refused".to_owned(),
            },
            "displaced",
        ),
    ];
    for (verdict, name) in cases {
        let line = outcome(
            4,
            &reported(20, 3),
            Some(t(17)),
            &verdict,
            &answered("stop"),
        );
        assert_eq!(line, format!("4 20 3 17 9 {name} stop"), "{name}");
    }
}

#[test]
fn every_way_a_turn_ends_has_its_word() {
    let error = |kind: Option<&str>| ServerError {
        kind: kind.map(str::to_owned),
        code: None,
        message: "m".to_owned(),
    };
    let cases = [
        (answered("tool_calls"), "tool_calls"),
        (answered("length"), "length"),
        (TurnEnd::Answered { finish: None }, "-"),
        (partial(Ended::Cancelled), "cancelled"),
        (partial(Ended::Cut), "cut"),
        (
            partial(Ended::StreamError {
                error: error(Some("server_error")),
            }),
            "error:server_error",
        ),
        (
            partial(Ended::StreamError { error: error(None) }),
            "error:unknown",
        ),
        (
            partial(Ended::Malformed {
                what: "x".to_owned(),
            }),
            "error:malformed",
        ),
        (
            partial(Ended::FirstTokenTimeout {
                waited: Millis::new(5),
            }),
            "error:first_token_timeout",
        ),
        (
            partial(Ended::Stalled {
                idle: Millis::new(120_000),
            }),
            "error:stalled",
        ),
        (
            TurnEnd::Refused {
                error: error(Some("server_error")),
            },
            "refused:server_error",
        ),
        (TurnEnd::Refused { error: error(None) }, "refused:unknown"),
    ];
    for (ended, word) in cases {
        assert_eq!(end(&ended), word, "{ended:?}");
    }
}

#[test]
fn a_line_has_seven_space_separated_fields_whatever_the_turn() {
    let ends = [
        answered("stop"),
        partial(Ended::Cut),
        partial(Ended::Cancelled),
        TurnEnd::Refused {
            error: ServerError {
                kind: Some("server_error".to_owned()),
                code: None,
                message: "tool-call markup: not closed".to_owned(),
            },
        },
    ];
    for ended in ends {
        let line = outcome(1, &reported(1, 0), Some(t(1)), &Verdict::NoFloor, &ended);
        assert_eq!(line.split(' ').count(), 7, "{line}");
    }
}
