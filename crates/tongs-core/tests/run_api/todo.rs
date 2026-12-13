#![cfg(test)]
//! The todo tool through the loop (design §7.11), with the public API and the scripted engine: the call's answer in a
//! `tool` entry, the call in `plan` mode, and what the model is shown at the tail of a request, each once: a list
//! carried into a later run, a person's edit, and the nudge once a run and never twice.

use std::sync::Arc;

use serde_json::Value;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NOTE_LEAD, NoteKind, ToolResult};
use tongs_core::journal::Journal;
use tongs_core::run::{Session, SessionSpec, Stop, Toolset, UserInput};
use tongs_core::todo::{CARRIED, NUDGE, Nudge, Number, Standing, TodoEdit, TodoList};
use tongs_core::tools::{
    AllPermit, AllowAll, ApprovalMode, LocalExecutor, ModeSeat, SchemaSubset, Scripted, TodoTool,
    Toolbox,
};
use tongs_core::workfolder::WorkFolder;

use super::support::{Rig, Step, TEST_GRACE, TempDir, kinds, result_of, rig};

/// Three steps: one done, one doing, one pending.
const THREE: &str = r#"{"items":[{"text":"a","state":"done"},{"text":"b","state":"doing"},{"text":"c","state":"pending"}]}"#;

/// Two pending steps and none doing.
const TWO_LEFT: &str =
    r#"{"items":[{"text":"a","state":"pending"},{"text":"b","state":"pending"}]}"#;

/// The built-in tools and `todo`, in the mode `seat` holds (`None`: no mode seat, every call allowed).
fn with_todo(seat: Option<Arc<ModeSeat>>, steps: Vec<Step>) -> Rig {
    let mut registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    registry
        .register(Arc::new(TodoTool::new().expect("the todo tool")))
        .expect("todo registers once");
    let approver: Arc<dyn tongs_core::tools::Approver> = match &seat {
        // No answers: a request to the person would end the run.
        Some(_) => Arc::new(Scripted::new(Vec::new())),
        None => Arc::new(AllowAll),
    };
    let tools = Toolset::new(registry, approver, Arc::new(LocalExecutor::new(TEST_GRACE)));
    let tools = match seat {
        Some(seat) => tools.mode(seat),
        None => tools,
    };
    rig().toolset(tools).build(steps)
}

/// A session listing `read` and `todo` over `dir`.
fn spec(dir: &TempDir) -> SessionSpec {
    SessionSpec::new()
        .tools(["read", "todo"])
        .work(WorkFolder::new([dir.path()]).expect("grant the test directory"))
}

/// The role and the text of the last message of the request `body`.
fn last_message(body: &[u8]) -> (String, String) {
    let value: Value = serde_json::from_slice(body).expect("the request body is JSON");
    let message = value["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .expect("the request has messages");
    (
        message["role"].as_str().unwrap_or_default().to_owned(),
        message["content"].as_str().unwrap_or_default().to_owned(),
    )
}

fn three() -> TodoList {
    TodoList::parse(THREE).expect("a list")
}

/// The list on the session's active path.
async fn list_of(rig: &Rig, session: &Session) -> TodoList {
    let tree = Journal::view(rig.store.as_ref(), session.id())
        .await
        .unwrap();
    Standing::on_path(&tree, &tree.path()).list().clone()
}

#[tokio::test]
async fn a_call_is_answered_with_the_counts_and_the_same_list_again_with_unchanged() {
    let dir = TempDir::new("todo-calls");
    let rig = with_todo(
        None,
        vec![
            Step::reply(&["First the list."])
                .call_raw("c1", "todo", THREE)
                .call_raw("c2", "todo", THREE),
            Step::reply(&["Done."]),
        ],
    );
    let session = rig.harness.new_session(spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("Go."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the two calls ran and the model answered"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "policy",
            "user",
            "assistant",
            "tool",
            "tool",
            "assistant"
        ],
        "a todo call has no effect, so no `started` is written before its result and no note after: {:?}",
        kinds(&entries)
    );
    let ToolResult::Output { text, .. } = result_of(&entries, "c1") else {
        panic!("the first call's result is its output");
    };
    assert_eq!(text, "3 items: 1 done, 1 doing, 1 pending", "the counts");
    let ToolResult::Output { text, .. } = result_of(&entries, "c2") else {
        panic!("the second call's result is its output");
    };
    assert_eq!(
        text, "unchanged: 3 items: 1 done, 1 doing, 1 pending",
        "the list as it was: said so, never echoed"
    );
    assert_eq!(
        list_of(&rig, &session).await,
        three(),
        "the list is the call's"
    );
    assert_eq!(
        session.todo().expect("no run is on"),
        three(),
        "and the host reads the same list"
    );
}

#[tokio::test]
async fn plan_mode_runs_the_call_and_asks_nobody() {
    let dir = TempDir::new("todo-plan");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    seat.set(ApprovalMode::Plan).expect("plan");
    let rig = with_todo(
        Some(Arc::clone(&seat)),
        vec![
            Step::reply(&["The steps."]).call_raw("c1", "todo", THREE),
            Step::reply(&["Here is the plan."]),
        ],
    );
    let session = rig.harness.new_session(spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("Plan it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the call ran and the model answered"
    );
    let entries = rig.entries(session.id()).await;
    assert!(
        matches!(result_of(&entries, "c1"), ToolResult::Output { .. }),
        "writing down what it means to do is not a call the mode refuses: {:?}",
        result_of(&entries, "c1")
    );
    assert_eq!(
        list_of(&rig, &session).await,
        three(),
        "the list is the call's"
    );
}

#[tokio::test]
async fn a_carried_list_is_shown_once_at_the_tail_of_the_next_run_s_first_message() {
    let dir = TempDir::new("todo-carried");
    let rig = with_todo(
        None,
        vec![
            Step::reply(&["The list."]).call_raw("c1", "todo", THREE),
            Step::reply(&["Starting on b."]),
            Step::reply(&["Still on b."]),
            Step::reply(&["B is nearly done."]),
        ],
    );
    let session = rig.harness.new_session(spec(&dir)).await.unwrap();
    let token = CancellationToken::new;
    session
        .prompt(UserInput::typed("Go."), token())
        .await
        .unwrap();
    // Run 2 carries the list with two items left: its first message ends with the block, once.
    session
        .prompt(UserInput::typed("And?"), token())
        .await
        .unwrap();
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 3, "two requests, then the carried run's one");
    assert_eq!(
        last_message(&seen[2].body),
        (
            "user".to_owned(),
            format!(
                "And?\n\n{NOTE_LEAD}{}\n{CARRIED}",
                three().block().unwrap_or_default()
            )
        ),
        "the block and the line that says to continue it or clear it, at the tail, after the person's words"
    );
    // Run 3: nothing changed, so nothing is shown again.
    session
        .prompt(UserInput::typed("And now?"), token())
        .await
        .unwrap();
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 4, "a request a run from here");
    assert_eq!(
        last_message(&seen[3].body),
        ("user".to_owned(), "And now?".to_owned()),
        "shown once for a change: no second block"
    );
}

#[tokio::test]
async fn a_person_s_edit_is_shown_once_at_the_tail_of_the_next_message() {
    let dir = TempDir::new("todo-edited");
    let rig = with_todo(
        None,
        vec![
            Step::reply(&["The list."]).call_raw("c1", "todo", THREE),
            Step::reply(&["Noted."]),
            Step::reply(&["Yes."]),
            Step::reply(&["Going on."]),
        ],
    );
    let session = rig.harness.new_session(spec(&dir)).await.unwrap();
    let token = CancellationToken::new;
    session
        .prompt(UserInput::typed("Go."), token())
        .await
        .unwrap();
    let done = session
        .edit_todo(TodoEdit::Done(Number::new(2).expect("two is a number")))
        .await
        .expect("the edit is recorded");
    assert_eq!(done.counts().done, 2, "the second item is done too");
    let entries = rig.entries(session.id()).await;
    assert!(
        entries
            .iter()
            .any(|entry| matches!(&entry.body, EntryBody::Todo(_))),
        "the edit is a todo entry: {:?}",
        kinds(&entries)
    );
    assert_eq!(
        list_of(&rig, &session).await,
        done,
        "the list on the path is the one after the edit"
    );
    session
        .prompt(UserInput::typed("And?"), token())
        .await
        .unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        last_message(&seen[2].body),
        (
            "user".to_owned(),
            format!(
                "And?\n\n{NOTE_LEAD}the person changed the todo list:\n{}",
                done.block().unwrap_or_default()
            )
        ),
        "the person's change, in the block, at the tail, after the person's words"
    );
    session
        .prompt(UserInput::typed("Well?"), token())
        .await
        .unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        last_message(&seen[3].body),
        ("user".to_owned(), "Well?".to_owned()),
        "shown once: not the edit again, and no carried block after it, since the note showed the list as it is"
    );
}

#[tokio::test]
async fn the_nudge_asks_once_a_run_and_never_twice_and_off_asks_nothing() {
    let dir = TempDir::new("todo-nudge");
    let rig = with_todo(
        None,
        vec![
            Step::reply(&["The list."]).call_raw("c1", "todo", TWO_LEFT),
            Step::reply(&["All set."]),
            Step::reply(&["Really done."]),
            Step::reply(&["All set."]),
        ],
    );
    let session = rig.harness.new_session(spec(&dir)).await.unwrap();
    let token = CancellationToken::new;
    // Off, the default: the model ends the run and the run ends.
    session
        .prompt(UserInput::typed("Go."), token())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    assert!(
        !entries.iter().any(|entry| matches!(
            &entry.body,
            EntryBody::Note(note) if note.note == NoteKind::TodoNudge
        )),
        "off: no nudge is written"
    );
    assert_eq!(rig.engine.seen().len(), 2, "off: two requests");

    // Once: the model ends the run with items left and no call, the run asks once more, and the model's second end is
    // the run's.
    session.set_todo_nudge(Nudge::Once).expect("no run is on");
    let end = session
        .prompt(UserInput::typed("Again."), token())
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the follow-up goes on in the turn it asked about: two model turns, one more request"
    );
    let entries = rig.entries(session.id()).await;
    let nudges = entries
        .iter()
        .filter(|entry| matches!(&entry.body, EntryBody::Note(note) if note.note == NoteKind::TodoNudge))
        .count();
    assert_eq!(nudges, 1, "once a run: {nudges} todo_nudge notes");
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 4, "the nudge is one request more");
    assert_eq!(
        last_message(&seen[3].body),
        (
            "user".to_owned(),
            format!(
                "{NOTE_LEAD}{}\n{NUDGE}",
                TodoList::parse(TWO_LEFT)
                    .expect("a list")
                    .block()
                    .unwrap_or_default()
            )
        ),
        "the block and the question, as a message of their own after the answer"
    );
}

// 2026-12-13 (issue #26): Event::CallFinished carries the validated TodoList from the call's final arguments, so a
// surface builds the live checklist without depending on streamed CallArgs pieces.
#[tokio::test]
async fn call_finished_carries_the_validated_todo_list_from_final_arguments() {
    use tongs_core::events::Event;

    let dir = TempDir::new("todo-event-list");
    let rig = with_todo(
        None,
        vec![
            Step::reply(&["Setting list."]).call_raw("c1", "todo", THREE),
            Step::reply(&["Done."]),
        ],
    );
    let session = rig.harness.new_session(spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(UserInput::typed("Go."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "run should finish normally after the todo tool call"
    );

    let seen_lists: Vec<_> = super::support::drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::CallFinished { tool, todo, .. } = event
                && tool.as_str() == "todo"
            {
                Some(todo)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        seen_lists,
        [Some(Arc::new(three()))],
        "CallFinished carries the exact TodoList parsed from the call's final arguments"
    );
}
