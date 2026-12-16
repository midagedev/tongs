use super::super::*;
use super::{committed, delta, enter, event, state, type_text};

fn answered(text: &str) -> State {
    let mut s = state(80, 24);
    type_text(&mut s, "hello");
    enter(&mut s);
    event(&mut s, delta(text));
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    s
}

fn ctrl_y(s: &mut State) -> Vec<Effect> {
    reduce(s, Msg::Key(Key::ctrl('y')))
}

#[test]
fn copying_an_answer_says_so_with_its_size_and_that_the_terminal_was_asked() {
    let mut s = answered("## Plan\nstep one\n");
    let effects = ctrl_y(&mut s);
    assert_eq!(
        effects,
        [Effect::Copy {
            text: "## Plan\nstep one\n".to_owned()
        }],
        "the copy itself is as before"
    );
    let rows = committed(&mut s);
    assert!(
        rows.iter()
            .any(|row| row.trim_end() == "· asked the terminal to copy the answer · 17 characters"),
        "a row says what was done, and no more than was done: {rows:?}"
    );
}

#[test]
fn copying_before_any_answer_says_there_is_nothing_to_copy() {
    let mut s = state(80, 24);
    assert_eq!(ctrl_y(&mut s), [Effect::Bell], "the bell is as before");
    let rows = committed(&mut s);
    assert!(
        rows.iter()
            .any(|row| row.trim_end() == "· nothing to copy yet: no answer has been written"),
        "{rows:?}"
    );
}
