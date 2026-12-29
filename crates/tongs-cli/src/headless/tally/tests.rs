use std::sync::Arc;

use tongs_core::engine::{CallId, EngineId, ModelName, ToolName};
use tongs_core::entry::NoteKind;
use tongs_core::events::{CallOutcome, Event, RetryCause, RunStart, TurnEnd, Wait};
use tongs_core::ids::EntryId;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::StopCheck;
use tongs_core::tools::{Millis, Said};
use tongs_core::units::{Tokens, UnixMillis};

use super::{Counts, Refusal, Tally};

fn finished(outcome: CallOutcome) -> Event {
    Event::CallFinished {
        call: CallId::new("c"),
        tool: ToolName::new("write"),
        entry: EntryId::from_bytes([1; 16]),
        outcome,
        change: None,
        todo: None,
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
        cache_break: None,
        model: None,
    }
}

#[test]
fn each_kind_of_refused_call_is_counted_by_the_name_it_ends_with() {
    let mut tally = Tally::default();
    let seen = [
        tally.see(&rejected("needs_approval: write a.txt asks", false)),
        tally.see(&rejected(
            "frozen: tests/spec.rs is read-only in this run",
            false,
        )),
        tally.see(&rejected("the user said no", true)),
        tally.see(&failed("denied_by_rule")),
        tally.see(&failed("denied_by_hook")),
        tally.see(&failed("plan_mode")),
        tally.see(&failed("not_found")),
        tally.see(&finished(CallOutcome::NotRun)),
        tally.see(&finished(CallOutcome::Output {
            exit: None,
            bytes: tongs_core::units::Bytes::new(0),
            preview: Arc::from(""),
            took: Millis::new(1),
            images: Vec::new(),
            said: Said::Nothing,
        })),
    ];
    assert_eq!(
        seen,
        [
            Some(Refusal::NeedsApproval),
            Some(Refusal::Frozen),
            Some(Refusal::Remembered),
            Some(Refusal::DeniedByRule),
            Some(Refusal::DeniedByHook),
            Some(Refusal::PlanMode),
            None,
            None,
            None
        ]
    );
    assert_eq!(
        tally.see(&failed("frozen")),
        Some(Refusal::Frozen),
        "post-call frozen failure counts as Refusal::Frozen"
    );
    assert_eq!(tally.calls(), 10, "every finished call is a call");
    assert_eq!(
        tally.refusals(),
        7,
        "total refusals includes post-call frozen"
    );
    assert_eq!(
        tally.exit_refusals(),
        5,
        "post-call frozen refusals do not force exit 80"
    );
    for (kind, count) in tally.refusals_by_kind() {
        let expected = if kind == Refusal::Frozen { 2 } else { 1 };
        assert_eq!(count, expected, "{}", kind.name());
    }
}

#[test]
fn a_remembered_rejection_cannot_spoof_frozen_or_needs_approval() {
    let mut tally = Tally::default();
    let spoofed_frozen = finished(CallOutcome::Rejected {
        why: "frozen: spoofed by remembered answer".to_owned(),
        remembered: true,
    });
    let spoofed_approval = finished(CallOutcome::Rejected {
        why: "needs_approval: spoofed by remembered answer".to_owned(),
        remembered: true,
    });
    assert_eq!(tally.see(&spoofed_frozen), Some(Refusal::Remembered));
    assert_eq!(tally.see(&spoofed_approval), Some(Refusal::Remembered));
    assert_eq!(tally.refusals(), 2);
    assert_eq!(
        tally.exit_refusals(),
        2,
        "spoofed remembered rejections must still force exit 80"
    );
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
    tally.see(&Event::TurnStarted { turn: 2 });
    tally.see(&delta("Kept"));
    tally.see(&retry(RetryCause::Status(503)));
    assert_eq!(tally.text(), "Kept");
}

fn delta(text: &str) -> Event {
    Event::TextDelta { text: text.into() }
}

fn noted(kind: NoteKind) -> Event {
    Event::Noted {
        entry: EntryId::from_bytes([3; 16]),
        note: kind,
        text: Arc::from("a note"),
    }
}

fn turn(tally: &mut Tally, turn: u32, text: &[&str]) {
    tally.see(&Event::TurnStarted { turn });
    for piece in text {
        tally.see(&delta(piece));
    }
    tally.see(&turn_ended(None, None, Verdict::NotReported));
}

#[test]
fn an_answer_cut_at_the_length_limit_and_continued_is_the_pieces_joined_with_nothing_between_them()
{
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["ab", "c"]);
    tally.see(&noted(NoteKind::Length));
    turn(&mut tally, 2, &["de", "f"]);
    assert_eq!(
        tally.text(),
        "abcdef",
        "both turns, in order, nothing between"
    );
    assert_eq!(tally.turns(), 2);
}

#[test]
fn each_cut_in_a_chain_adds_its_text_and_the_last_turn_ends_it() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["a"]);
    tally.see(&noted(NoteKind::Length));
    turn(&mut tally, 2, &["b"]);
    tally.see(&noted(NoteKind::Length));
    turn(&mut tally, 3, &["c"]);
    assert_eq!(tally.text(), "abc");
}

#[test]
fn a_cut_the_run_ends_on_is_the_whole_chain_and_a_cut_alone_is_its_own_text() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["abc"]);
    tally.see(&noted(NoteKind::Length));
    turn(&mut tally, 2, &["def"]);
    assert_eq!(
        tally.text(),
        "abcdef",
        "what arrived is what stdout holds: every piece"
    );
    let mut alone = Tally::default();
    turn(&mut alone, 1, &["abc"]);
    assert_eq!(alone.text(), "abc", "a cut with no go-on after it");
}

#[test]
fn a_note_of_another_kind_between_the_cut_and_the_next_turn_does_not_end_the_go_on() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["abc"]);
    tally.see(&noted(NoteKind::Length));
    tally.see(&noted(NoteKind::Deadline));
    turn(&mut tally, 2, &["def"]);
    assert_eq!(tally.text(), "abcdef");
}

#[test]
fn a_turn_that_ends_in_calls_is_left_behind_by_the_next_turn_as_before_and_so_is_a_chain() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["let me look"]);
    turn(&mut tally, 2, &["the answer"]);
    assert_eq!(
        tally.text(),
        "the answer",
        "a turn that ended in calls is not the answer"
    );
    let mut chain = Tally::default();
    turn(&mut chain, 1, &["abc"]);
    chain.see(&noted(NoteKind::Length));
    turn(&mut chain, 2, &["def and a call"]);
    chain.see(&finished(CallOutcome::NotRun));
    turn(&mut chain, 3, &["the answer"]);
    assert_eq!(
        chain.text(),
        "the answer",
        "the cut answer and its continuation led to calls, so neither is the answer"
    );
}

#[test]
fn a_retry_in_the_turn_that_goes_on_takes_back_that_turns_text_and_never_the_cut_turns() {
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
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["abc"]);
    tally.see(&noted(NoteKind::Length));
    tally.see(&Event::TurnStarted { turn: 2 });
    tally.see(&delta("de"));
    tally.see(&retry(RetryCause::Stream));
    assert_eq!(
        tally.text(),
        "abc",
        "the failed attempt's `de` is gone and the cut turn's text stays"
    );
    tally.see(&delta("def"));
    assert_eq!(tally.text(), "abcdef", "the retry's text follows it");
    tally.see(&retry(RetryCause::Status(503)));
    assert_eq!(tally.text(), "abcdef");
}

#[test]
fn a_turn_that_goes_on_from_a_cut_and_holds_nothing_is_asked_again_from_the_same_place() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["abc"]);
    tally.see(&noted(NoteKind::Length));
    turn(&mut tally, 2, &[]);
    tally.see(&noted(NoteKind::Empty));
    turn(&mut tally, 3, &["def"]);
    assert_eq!(
        tally.text(),
        "abcdef",
        "the empty turn between the cut and the continuation takes nothing away"
    );
    let mut plain = Tally::default();
    turn(&mut plain, 1, &[]);
    plain.see(&noted(NoteKind::Empty));
    turn(&mut plain, 2, &["Here it is."]);
    assert_eq!(plain.text(), "Here it is.");
}

fn call_start() -> Event {
    Event::CallStart {
        index: 0,
        id: CallId::new("c"),
        name: ToolName::new("shell"),
    }
}

#[test]
fn an_answer_given_before_a_note_on_running_jobs_stays_and_what_is_said_next_follows_it() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["The answer.\n"]);
    tally.see(&noted(NoteKind::Job));
    tally.see(&Event::TurnStarted { turn: 2 });
    tally.see(&delta("Let me stop it."));
    tally.see(&call_start());
    tally.see(&turn_ended(None, None, Verdict::NotReported));
    tally.see(&noted(NoteKind::Job));
    assert_eq!(
        tally.text(),
        "The answer.\n\nLet me stop it.",
        "a run cut here still holds its answer"
    );
    turn(&mut tally, 3, &["Stopped."]);
    assert_eq!(tally.text(), "The answer.\n\nStopped.");
    assert_eq!(
        tally.last_text(),
        "Stopped.",
        "a schema is held against the last turn alone"
    );
}

#[test]
fn a_run_that_says_nothing_after_the_note_on_its_jobs_ends_with_the_answer_it_gave() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["The answer."]);
    tally.see(&noted(NoteKind::Job));
    turn(&mut tally, 2, &["\n"]);
    assert_eq!(tally.text(), "The answer.");
}

#[test]
fn a_job_note_after_a_turn_with_calls_or_a_cut_turn_keeps_no_answer() {
    let mut called = Tally::default();
    called.see(&Event::TurnStarted { turn: 1 });
    called.see(&delta("let me look"));
    called.see(&call_start());
    called.see(&turn_ended(None, None, Verdict::NotReported));
    called.see(&noted(NoteKind::Job));
    turn(&mut called, 2, &["the answer"]);
    assert_eq!(called.text(), "the answer");
    let mut cut = Tally::default();
    turn(&mut cut, 1, &["abc"]);
    cut.see(&noted(NoteKind::Length));
    cut.see(&noted(NoteKind::Job));
    turn(&mut cut, 2, &["def"]);
    assert_eq!(cut.text(), "abcdef", "the cut answer goes on, once");
}

#[test]
fn an_answer_a_stop_check_returned_is_replaced_by_the_next_though_a_job_ended_meanwhile() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["Done."]);
    tally.see(&Event::Checked {
        entry: Some(EntryId::from_bytes([4; 16])),
        check: Arc::new(StopCheck::Returned {
            nth: 1,
            lines: vec!["lint: a.txt:1 bad".to_owned()],
        }),
    });
    tally.see(&noted(NoteKind::Job));
    turn(&mut tally, 2, &["Fixed and done."]);
    assert_eq!(tally.text(), "Fixed and done.");
}

#[test]
fn an_answer_with_open_todos_is_replaced_by_the_next() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["Done."]);
    tally.see(&noted(NoteKind::TodoNudge));
    tally.see(&noted(NoteKind::Job));
    turn(&mut tally, 2, &["Now all of it is done."]);
    assert_eq!(tally.text(), "Now all of it is done.");
}

#[test]
fn a_run_cut_right_after_the_note_on_its_jobs_holds_its_answer_once() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["The answer."]);
    tally.see(&noted(NoteKind::Job));
    assert_eq!(tally.text(), "The answer.");
}

#[test]
fn an_answer_sent_again_after_an_empty_cut_in_its_own_turn_is_kept_once() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &[]);
    tally.see(&noted(NoteKind::Length));
    tally.see(&delta("The answer."));
    tally.see(&turn_ended(None, None, Verdict::NotReported));
    tally.see(&noted(NoteKind::Job));
    turn(&mut tally, 2, &["Stopped."]);
    assert_eq!(tally.text(), "The answer.\n\nStopped.");
    assert_eq!(tally.last_text(), "Stopped.");
}

#[test]
fn a_summary_sent_again_after_the_run_takes_nothing_from_its_answer() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["The answer."]);
    tally.see(&noted(NoteKind::Job));
    turn(&mut tally, 2, &["Stopped."]);
    tally.see(&started(RunStart::Compaction));
    tally.see(&Event::Waiting {
        wait: Wait::Retry {
            attempt: 1,
            of: 5,
            after: Millis::new(1_000),
            cause: RetryCause::Stream,
            why: tongs_core::events::Refusal::of(&"stream_error: overloaded — wait"),
        },
        since: UnixMillis::new(0),
    });
    assert_eq!(tally.text(), "The answer.\n\nStopped.");
    assert_eq!(tally.retries(), 1, "the retry is still counted");
}

fn started(how: RunStart) -> Event {
    Event::RunStarted {
        how,
        engine: EngineId {
            backend: "llama.cpp".to_owned(),
            served_model: ModelName::new("m"),
            fingerprint: "ab".repeat(32),
        },
    }
}

#[test]
fn a_new_prompt_starts_with_no_answer_kept_and_a_compaction_takes_none_away() {
    let mut tally = Tally::default();
    turn(&mut tally, 1, &["The answer."]);
    tally.see(&noted(NoteKind::Job));
    turn(&mut tally, 2, &["Stopped."]);
    tally.see(&started(RunStart::Compaction));
    assert_eq!(tally.text(), "The answer.\n\nStopped.");
    tally.see(&started(RunStart::Prompt));
    tally.see(&noted(NoteKind::Job));
    turn(&mut tally, 3, &["{}"]);
    assert_eq!(tally.text(), "{}", "the repair of a schema stands alone");
}
