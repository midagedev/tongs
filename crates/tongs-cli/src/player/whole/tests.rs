//! Which ends of a prompt's run are a whole answer, and what each of the others says and exits with. The run against a
//! server (a length-cut answer, an empty one, a normal one) is in `tests/first_hour.rs`.

use std::sync::Arc;

use tongs_core::digest::PrefixDigest;
use tongs_core::engine::Answer;
use tongs_core::engine::{Call, CallId, EngineId, ModelName, ToolName};
use tongs_core::entry::{EmptyEntry, Entry, EntryBody, Origin, Reask, Sent, UserEntry};
use tongs_core::ids::EntryId;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::{Limits, RunEnd, Stop};
use tongs_core::units::UnixMillis;
use tongs_core::wire::RequestFields;

use super::Incomplete;
use crate::exit::Exit;

/// The answer of `text` that ended with `finish`.
fn answer(text: &str, finish: Option<&str>) -> Answer {
    Answer {
        text: text.to_owned(),
        finish: finish.map(str::to_owned),
        ..Answer::default()
    }
}

/// Every reason a run stops, which is not the model ending its turn.
const OTHER_STOPS: [Stop; 5] = [
    Stop::Length,
    Stop::TurnLimit,
    Stop::SlipLimit,
    Stop::RepeatLimit,
    Stop::Cancelled,
];

#[test]
fn a_turn_the_model_ended_by_itself_with_text_is_the_one_whole_answer() {
    assert_eq!(
        Incomplete::of(Stop::EndTurn, Some(&answer("Hello there.", Some("stop")))),
        Ok(())
    );
}

#[test]
fn a_run_that_stopped_for_any_other_reason_is_never_whole_whatever_its_last_answer_says() {
    for stop in OTHER_STOPS {
        for last in [None, Some(answer("A full text.", Some("stop")))] {
            assert_eq!(
                Incomplete::of(stop, last.as_ref()),
                Err(Incomplete::Stopped(stop)),
                "{stop:?} with {last:?}: the model did not end its turn, so the text is not the whole of it"
            );
        }
    }
}

#[test]
fn an_answer_with_no_text_is_empty_and_blank_space_is_no_text() {
    for text in ["", " ", "\n\t \n"] {
        assert_eq!(
            Incomplete::of(Stop::EndTurn, Some(&answer(text, Some("stop")))),
            Err(Incomplete::Empty),
            "{text:?}"
        );
    }
}

#[test]
fn an_answer_with_a_call_is_never_empty_whatever_its_text() {
    let call = Call {
        id: CallId::new("c1"),
        name: ToolName::new("read"),
        arguments: "{}".to_owned(),
    };
    let with_call = Answer {
        calls: vec![call],
        ..answer("", Some("stop"))
    };
    assert_ne!(
        Incomplete::of(Stop::EndTurn, Some(&with_call)),
        Err(Incomplete::Empty),
        "an answer that holds a call is not the empty case"
    );
}

/// A run that ended on an `empty` entry the run's own record says was `reask`.
fn ended_empty(reask: Reask, stop: Stop) -> RunEnd {
    RunEnd {
        stop,
        turns: 2,
        last: Arc::new(Entry {
            id: EntryId::from_bytes([2; 16]),
            parent: None,
            at: UnixMillis::new(0),
            body: EntryBody::Empty(EmptyEntry {
                answer: answer("", Some("stop")),
                request: Sent {
                    digest: PrefixDigest::from_bytes([0; 32]),
                    messages: 1,
                    engine: EngineId {
                        backend: "b".to_owned(),
                        served_model: ModelName::new("m"),
                        fingerprint: "f".to_owned(),
                    },
                    fields: RequestFields {
                        model: ModelName::new("m"),
                        max_tokens: None,
                        temperature: None,
                        tool_choice: None,
                        parallel_tool_calls: None,
                        reasoning_effort: None,
                        thinking: None,
                        reasoning_budget: None,
                        budget_field: None,
                    },
                },
                usage: Usage {
                    reused: Reused::NotReported,
                    completion: None,
                },
                speed: None,
                verdict: Verdict::NoFloor,
                reask,
                model: None,
            }),
        }),
    }
}

#[test]
fn a_run_that_ended_on_a_second_empty_answer_says_it_was_asked_twice_and_one_not_asked_again_does_not()
 {
    assert_eq!(
        Incomplete::of_end(&ended_empty(Reask::Twice, Stop::EndTurn)),
        Err(Incomplete::EmptyTwice)
    );
    for reask in [Reask::Barred, Reask::Asked] {
        assert_eq!(
            Incomplete::of_end(&ended_empty(reask, Stop::EndTurn)),
            Err(Incomplete::Empty),
            "{reask:?}: the run did not ask again after this one, whatever its journal entry says of asking"
        );
    }
    assert_eq!(
        Incomplete::of_end(&ended_empty(Reask::Barred, Stop::TurnLimit)),
        Err(Incomplete::Stopped(Stop::TurnLimit)),
        "a run that stopped at its limit says the limit"
    );
}

#[test]
fn a_finish_reason_that_is_not_stop_is_named_with_or_without_text() {
    for text in ["", "Some text."] {
        assert_eq!(
            Incomplete::of(Stop::EndTurn, Some(&answer(text, Some("content_filter")))),
            Err(Incomplete::Finish(Some("content_filter".to_owned()))),
            "{text:?}: the finish reason is the more telling of the two"
        );
    }
    assert_eq!(
        Incomplete::of(Stop::EndTurn, Some(&answer("Some text.", None))),
        Err(Incomplete::Finish(None)),
        "a stream that named no finish reason did not say the model stopped"
    );
}

#[test]
fn an_end_with_no_answer_of_the_model_to_read_is_a_defect_not_an_answer() {
    assert_eq!(
        Incomplete::of(Stop::EndTurn, None),
        Err(Incomplete::NoAnswer)
    );
    // Through the run's own record: its last entry is a user entry, which holds no answer.
    let end = RunEnd {
        stop: Stop::EndTurn,
        turns: 1,
        last: Arc::new(Entry {
            id: EntryId::from_bytes([1; 16]),
            parent: None,
            at: UnixMillis::new(0),
            body: EntryBody::User(UserEntry {
                text: "hi".to_owned(),
                origin: Origin::Typed,
                image: None,
            }),
        }),
    };
    assert_eq!(Incomplete::of_end(&end), Err(Incomplete::NoAnswer));
}

#[test]
fn every_case_has_its_name_its_exit_code_and_a_line_that_reads_as_a_refusal() {
    let cases = [
        (
            Incomplete::Stopped(Stop::Length),
            "incomplete_answer",
            Exit::Incomplete,
        ),
        (
            Incomplete::Stopped(Stop::SlipLimit),
            "incomplete_answer",
            Exit::Incomplete,
        ),
        (
            Incomplete::Finish(Some("content_filter".to_owned())),
            "incomplete_answer",
            Exit::Incomplete,
        ),
        (
            Incomplete::Finish(None),
            "incomplete_answer",
            Exit::Incomplete,
        ),
        (Incomplete::Empty, "incomplete_answer", Exit::Incomplete),
        (
            Incomplete::EmptyTwice,
            "incomplete_answer",
            Exit::Incomplete,
        ),
        (Incomplete::NoAnswer, "internal", Exit::Internal),
    ];
    for (case, name, exit) in cases {
        let text = case.to_string();
        assert_eq!(case.name(), name, "{text}");
        assert_eq!(case.exit(), exit, "{text}");
        assert!(text.starts_with(&format!("{name}: ")), "{text}");
        assert!(
            text.contains(" — ") && !text.contains('\n'),
            "{text}: one line with a next step"
        );
    }
    // RE-PIN(2026-12-14): `slip_limit` and `repeat_limit` save the session up to the stop point, so directing the
    // user to `tongs run -c PROMPT` (or `--session ID`) preserves the warm session instead of restarting from scratch.
    assert_eq!(
        Incomplete::Stopped(Stop::SlipLimit).to_string(),
        format!(
            "incomplete_answer: the run stopped at `slip_limit` ({} turns in a row with no usable tool call) before the model ended its turn, and the session is saved up to there — `tongs run -c PROMPT` (or `--session ID`) goes on from it",
            Limits::default().slips
        ),
        "slip_limit names the turn bound and directs the user to resume the saved session"
    );
    assert_eq!(
        Incomplete::Stopped(Stop::RepeatLimit).to_string(),
        "incomplete_answer: the run stopped at `repeat_limit` (the model repeated a tool call whose result it already had) before the model ended its turn, and the session is saved up to there — `tongs run -c PROMPT` (or `--session ID`) goes on from it",
        "repeat_limit directs the user to resume the saved session"
    );
    assert_eq!(
        Incomplete::Stopped(Stop::Cancelled).to_string(),
        "incomplete_answer: the run stopped at `cancelled` before the model ended its turn, and what arrived is on stdout — run the prompt again",
        "other stops remain named as the run spells them"
    );
}

// 2026-12-13: the default of `--max-turns` has been the harness's own limit since 2026-12-12 (100 turns); this line still
// said 24, the bound from before that. It now says whatever `Limits::default()` holds, so the two cannot drift apart again.
#[test]
fn the_turn_limit_line_names_the_default_of_max_turns_as_the_limits_hold_it() {
    let line = Incomplete::Stopped(Stop::TurnLimit).to_string();
    assert_eq!(
        line,
        format!(
            "incomplete_answer: the run stopped at `turn_limit`, the bound on its turns (`--max-turns`, {} unless given), before the model ended its turn, and the session is saved up to there — raise --max-turns, or `tongs run -c PROMPT` goes on from it",
            Limits::default().turns
        ),
        "the line whole, with the default read from the limits rather than written out a second time"
    );
    assert_eq!(
        Limits::default().turns,
        100,
        "the default the line names today (PIN 2026-12-12 in the harness); if this moves, the line moves with it"
    );
    assert!(
        !line.contains("24 unless given"),
        "the bound from before 2026-12-12 is not said: {line}"
    );
}
