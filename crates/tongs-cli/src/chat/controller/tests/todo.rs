//! `/todo` through the controller: what it asks of the runtime, once no run is going, and what the person is told when
//! the change was recorded or refused.

use super::*;
use tongs_core::run::SessionError;
use tongs_core::todo::{Number, TodoEdit, TodoError, TodoList};

/// The actions the controller has now.
fn asked(rig: &mut Rig) -> Vec<Action> {
    rig.chat.actions()
}

fn edits(actions: &[Action]) -> Vec<TodoEdit> {
    actions
        .iter()
        .filter_map(|action| {
            if let Action::EditTodo { edit } = action {
                Some(edit.clone())
            } else {
                None
            }
        })
        .collect()
}

fn wake(rig: &mut Rig, wake: Wake) {
    let now = rig.at();
    rig.chat.wake(wake, now);
}

/// A controller on a session that lists the `todo` tool.
fn on_a_session_with_todo() -> Rig {
    let mut rig = Rig::new();
    rig.chat.todo(&["read".to_owned(), "todo".to_owned()]);
    let mut open = opening(Began::New);
    open.replay = Replay {
        tools: SessionTools::Made,
        ..Replay::default()
    };
    rig.chat.open(open);
    drop(rig.chat.actions());
    rig
}

fn four() -> TodoList {
    TodoList::parse(
        r#"{"items":[{"text":"read the parser","state":"done"},{"text":"fix the bound","state":"doing"},{"text":"run the tests","state":"pending"}]}"#,
    )
    .expect("a list")
}

/// The list after `/todo add fix the bound`: the new item last, pending.
fn five() -> TodoList {
    TodoList::parse(
        r#"{"items":[{"text":"read the parser","state":"done"},{"text":"fix the bound","state":"doing"},{"text":"run the tests","state":"pending"},{"text":"fix the bound","state":"pending"}]}"#,
    )
    .expect("a list")
}

fn slash(rig: &mut Rig, line: &str) -> String {
    rig.typed(line);
    rig.key(Key::plain(KeyCode::Enter));
    rig.run_until_quiet()
}

#[test]
fn slash_todo_lists_what_the_screen_holds_and_asks_nothing() {
    let mut rig = on_a_session_with_todo();
    let screen = slash(&mut rig, "/todo");
    assert!(
        screen.contains("todo: the list is empty"),
        "an empty list is one dim row: {screen}"
    );
    assert!(
        asked(&mut rig).is_empty(),
        "nothing is asked of the runtime for the bare command"
    );
    wake(
        &mut rig,
        Wake::Todo(Ok((TodoEdit::Add("write the docs".to_owned()), four()))),
    );
    let screen = slash(&mut rig, "/todo");
    for row in [
        "1 ✓ read the parser",
        "2 ● fix the bound (stopped)",
        "3 · run the tests",
    ] {
        assert!(screen.contains(row), "{row}: {screen}");
    }
}

#[test]
fn a_change_is_asked_of_the_runtime_once_and_its_answer_is_one_dim_row() {
    let mut rig = on_a_session_with_todo();
    slash(&mut rig, "/todo add fix the bound");
    let asked = asked(&mut rig);
    assert_eq!(
        edits(&asked),
        [TodoEdit::Add("fix the bound".to_owned())],
        "the change is the runtime's to record, once: {asked:?}"
    );
    wake(
        &mut rig,
        Wake::Todo(Ok((TodoEdit::Add("fix the bound".to_owned()), five()))),
    );
    let screen = rig.run_until_quiet();
    assert!(
        screen.contains("todo: added \"fix the bound\""),
        "one dim row says what changed: {screen}"
    );
    let screen = slash(&mut rig, "/todo");
    assert!(
        screen.contains("4 · fix the bound"),
        "and the screen holds the list after it, the new item last: {screen}"
    );
}

#[test]
fn a_refused_change_is_said_by_name_with_the_next_step_and_the_list_stands() {
    let mut rig = on_a_session_with_todo();
    wake(
        &mut rig,
        Wake::Todo(Ok((TodoEdit::Add("fix the bound".to_owned()), four()))),
    );
    rig.run_until_quiet();
    slash(&mut rig, "/todo done 9");
    let asked = asked(&mut rig);
    assert_eq!(
        edits(&asked),
        [TodoEdit::Done(Number::new(9).expect("nine is a number"))],
        "{asked:?}"
    );
    wake(
        &mut rig,
        Wake::Todo(Err(SessionError::Todo(TodoError::NoSuchItem {
            item: 9,
            count: 3,
        }))),
    );
    let screen = rig.run_until_quiet();
    assert!(
        screen.contains("todo_no_such_item") && screen.contains("/todo shows the"),
        "the refusal's own words, as every refusal row is drawn: {screen}"
    );
    let screen = slash(&mut rig, "/todo");
    assert!(
        screen.contains("3 · run the tests") && !screen.contains("4 "),
        "the list is as it was: {screen}"
    );
}

#[test]
fn while_a_run_is_going_a_change_is_refused_on_screen_and_nothing_is_asked() {
    let mut rig = on_a_session_with_todo();
    let _cancel = rig.send("go");
    // A running turn never goes quiet: one frame is read instead.
    rig.typed("/todo clear");
    rig.key(Key::plain(KeyCode::Enter));
    let screen = rig.draw();
    assert!(
        screen.contains("/todo changes the list between runs"),
        "said on screen: {screen}"
    );
    assert!(
        edits(&asked(&mut rig)).is_empty(),
        "the runtime is asked for no change"
    );
}

#[test]
fn with_the_tool_off_the_command_says_so_and_changes_nothing() {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    drop(rig.chat.actions());
    let screen = slash(&mut rig, "/todo");
    assert!(screen.contains("todo: off"), "{screen}");
    let screen = slash(&mut rig, "/todo add anything");
    assert!(
        screen.contains("the todo list is off in this session"),
        "{screen}"
    );
    assert!(edits(&asked(&mut rig)).is_empty(), "nothing is asked");
}
