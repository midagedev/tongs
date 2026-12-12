//! What a run counts from its events.

use std::sync::Arc;

use tongs_core::engine::{CallId, ToolName};
use tongs_core::events::{CallOutcome, Event, RetryCause, TurnEnd, Wait};
use tongs_core::ids::EntryId;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::tools::Millis;
use tongs_core::units::{Tokens, UnixMillis};

use super::{Counts, Refusal, Tally};

fn finished(outcome: CallOutcome) -> Event {
    Event::CallFinished {
        call: CallId::new("c"),
        tool: ToolName::new("write"),
        entry: EntryId::from_bytes([1; 16]),
        outcome,
    }
}

fn rejected(why: &str, remembered: bool) -> Event {
    finished(CallOutcome::Rejected {
        why: why.to_owned(),
        remembered,
    })
}

fn failed(name: &str) -> Event {
    finished(CallOutcome::Failed {
        error: tongs_core::entry::ErrorName::new(name).unwrap(),
        refusal: tongs_core::events::Refusal::of(&"x: y — z"),
        took: None,
    })
}

fn turn_ended(prompt: Option<(u64, u64)>, completion: Option<u64>, verdict: Verdict) -> Event {
    Event::TurnEnded {
        turn: 1,
        speed: None,
        entry: EntryId::from_bytes([2; 16]),
        end: TurnEnd::Answered { finish: None },
        usage: Usage {
            reused: prompt.map_or(Reused::NotReported, |(prompt, cached)| Reused::Reported {
                prompt: Tokens::new(prompt),
                cached: Tokens::new(cached),
            }),
            completion: completion.map(Tokens::new),
        },
        reread: None,
        verdict,
        model: None,
    }
}

#[test]
fn each_kind_of_refused_call_is_counted_by_the_name_it_ends_with() {
    let mut tally = Tally::default();
    let seen = [
        tally.see(&rejected("needs_approval: write a.txt asks", false)),
        tally.see(&rejected("the user said no", true)),
        tally.see(&failed("denied_by_rule")),
        tally.see(&failed("plan_mode")),
        tally.see(&failed("not_found")),
        tally.see(&finished(CallOutcome::NotRun)),
        tally.see(&finished(CallOutcome::Output {
            exit: None,
            bytes: tongs_core::units::Bytes::new(0),
            preview: Arc::from(""),
            took: Millis::new(1),
            images: Vec::new(),
        })),
    ];
    assert_eq!(
        seen,
        [
            Some(Refusal::NeedsApproval),
            Some(Refusal::Remembered),
            Some(Refusal::DeniedByRule),
            Some(Refusal::PlanMode),
            None,
            None,
            None
        ]
    );
    assert_eq!(tally.calls(), 7, "every finished call is a call");
    assert_eq!(tally.refusals(), 4);
    for (kind, count) in tally.refusals_by_kind() {
        assert_eq!(count, 1, "{}", kind.name());
    }
}

#[test]
fn a_refusal_of_each_kind_is_counted_for_that_kind_alone_and_in_the_total() {
    let kinds = Counts::default().each().map(|(kind, _)| kind);
    for (index, kind) in kinds.into_iter().enumerate() {
        assert!(
            !kinds[..index].contains(&kind),
            "{}: a kind is listed once",
            kind.name()
        );
        let mut counts = Counts::default();
        counts.bump(kind);
        counts.bump(kind);
        let counted: Vec<(Refusal, u32)> = counts
            .each()
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .collect();
        assert_eq!(counted, [(kind, 2)], "{}", kind.name());
    }
}

#[test]
fn the_answer_is_the_text_of_the_last_turn_and_the_tokens_are_summed_where_reported() {
    let mut tally = Tally::default();
    let text = |piece: &str| Event::TextDelta {
        text: Arc::from(piece),
    };
    tally.see(&Event::TurnStarted { turn: 1 });
    tally.see(&text("let me look"));
    tally.see(&turn_ended(Some((100, 0)), Some(5), Verdict::NoFloor));
    tally.see(&Event::TurnStarted { turn: 2 });
    tally.see(&text("the answer "));
    tally.see(&text("is 4"));
    tally.see(&turn_ended(Some((120, 100)), None, Verdict::NoFloor));
    assert_eq!(
        tally.text(),
        "the answer is 4",
        "the earlier turn's words are not the answer"
    );
    assert_eq!(tally.turns(), 2);
    assert_eq!(
        (
            tally.prompt().get(),
            tally.cached().get(),
            tally.completion().get()
        ),
        (Some(220), Some(100), Some(5))
    );
    assert_eq!(tally.last_prompt(), Some(Tokens::new(120)));
    let verdicts: Vec<_> = tally.verdicts().collect();
    assert_eq!(verdicts, [("no_floor", 2)]);
}

#[test]
fn a_count_no_request_reported_stays_unknown_and_is_never_zero() {
    let mut tally = Tally::default();
    tally.see(&turn_ended(None, None, Verdict::NotReported));
    assert_eq!(
        (
            tally.prompt().get(),
            tally.cached().get(),
            tally.completion().get()
        ),
        (None, None, None)
    );
    assert_eq!(tally.last_prompt(), None);
}

#[test]
fn each_retry_wait_is_counted_with_its_wait_and_no_other_wait_is() {
    let mut tally = Tally::default();
    let waiting = |wait| Event::Waiting {
        wait,
        since: UnixMillis::new(0),
    };
    let retry = |attempt, after| Wait::Retry {
        attempt,
        of: 5,
        after: Millis::new(after),
        cause: RetryCause::Connect,
        why: tongs_core::events::Refusal::of(&"connect: no response — wait"),
    };
    assert_eq!((tally.retries(), tally.retry_wait()), (0, Millis::new(0)));
    for event in [
        waiting(Wait::Summary),
        waiting(retry(1, 1_000)),
        waiting(Wait::Tool {
            call: CallId::new("c"),
        }),
        waiting(retry(2, 2_500)),
    ] {
        tally.see(&event);
    }
    assert_eq!(
        (tally.retries(), tally.retry_wait()),
        (2, Millis::new(3_500)),
        "two retries, their waits summed; a request's or a tool's wait is not one"
    );
}

/// Added 2026-12-13: the attempt that failed in the stream had streamed part of the turn's text, and the retried
/// request replaces it, so the text the run reports (`result.text`, the last turn's answer) is the retry's and never the
/// two joined. FAIL-first: the tally cleared its text only at a turn's start, so it read `ParHi.`.
#[test]
fn the_text_of_a_stream_that_failed_is_dropped_when_its_request_is_sent_again() {
    let mut tally = Tally::default();
    let delta = |text: &str| Event::TextDelta { text: text.into() };
    let retry = |cause| Event::Waiting {
        wait: Wait::Retry {
            attempt: 1,
            of: 5,
            after: Millis::new(1_000),
            cause,
            why: tongs_core::events::Refusal::of(&"stream_error: overloaded — wait"),
        },
        since: UnixMillis::new(0),
    };
    tally.see(&Event::TurnStarted { turn: 1 });
    tally.see(&delta("Par"));
    tally.see(&retry(RetryCause::Stream));
    tally.see(&delta("Hi."));
    assert_eq!(tally.text(), "Hi.", "the retry's text alone");
    // A refusal before any stream began had streamed nothing: a retry of it drops nothing.
    tally.see(&Event::TurnStarted { turn: 2 });
    tally.see(&delta("Kept"));
    tally.see(&retry(RetryCause::Status(503)));
    assert_eq!(tally.text(), "Kept");
}
