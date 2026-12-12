//! The rule for an answer that held nothing ([`Answer::held_nothing`]), over every field it reads.

use super::{Answer, Call, CallId, FINISH_STOP, ToolName};

/// An answer of `text` that ended with `finish`.
fn answer(text: &str, finish: Option<&str>) -> Answer {
    Answer {
        text: text.to_owned(),
        finish: finish.map(str::to_owned),
        ..Answer::default()
    }
}

#[test]
fn a_stop_with_no_text_and_no_call_held_nothing_and_blank_space_is_no_text() {
    for text in ["", " ", "\n\t \n"] {
        assert!(answer(text, Some(FINISH_STOP)).held_nothing(), "{text:?}");
    }
}

#[test]
fn reasoning_is_not_an_answer() {
    let thought = Answer {
        reasoning: "a long plan".to_owned(),
        ..answer("", Some(FINISH_STOP))
    };
    assert!(thought.held_nothing());
}

#[test]
fn text_or_a_call_or_another_ending_is_not_nothing() {
    assert!(!answer("Fine.", Some(FINISH_STOP)).held_nothing());
    let with_call = Answer {
        calls: vec![Call {
            id: CallId::new("c1"),
            name: ToolName::new("read"),
            arguments: "{}".to_owned(),
        }],
        ..answer("", Some(FINISH_STOP))
    };
    assert!(!with_call.held_nothing(), "a call is something");
    for finish in [
        Some("length"),
        Some("tool_calls"),
        Some("content_filter"),
        None,
    ] {
        assert!(
            !answer("", finish).held_nothing(),
            "finish {finish:?} is not a model that stopped by itself"
        );
    }
}
