//! Which ends of a prompt's run are a whole answer, and what each of the others says and exits with. The run against a
//! server (a length-cut answer, an empty one, a normal one) is in `tests/first_hour.rs`.

use std::sync::Arc;

use tongs_core::engine::Answer;
use tongs_core::entry::{Entry, EntryBody, Origin, UserEntry};
use tongs_core::ids::EntryId;
use tongs_core::run::{RunEnd, Stop};
use tongs_core::units::UnixMillis;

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
    assert_eq!(
        Incomplete::Stopped(Stop::SlipLimit).to_string(),
        "incomplete_answer: the run stopped at `slip_limit` before the model ended its turn, and what arrived is on stdout — run the prompt again",
        "a stop that is not the length limit is named as the run spells it"
    );
}
