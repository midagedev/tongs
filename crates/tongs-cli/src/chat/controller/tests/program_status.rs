use super::*;
use crate::chat::context::Context;
use crate::chat::controller::Entry;
use crate::chat::editor::{CommandLine, Editor, Outcome, Variable};
use crate::config::CompactAt;
use tongs_tui::{Show, ShowKey};

const IDLE: &str = "state=idle:app=tongs";
const WORKING: &str = "state=working:app=tongs";
const BLOCKED: &str = "state=blocked:kind=permission:app=tongs:msg=c2hlbGw=";
const DONE: &str = "state=done:app=tongs";
const FAILED: &str = "state=error:app=tongs";

fn frame(rig: &mut Rig) -> Vec<String> {
    rig.now += FRAME_MS + 1;
    rig.chat.clock(Mono(rig.now));
    let bytes = rig.chat.frame(Mono(rig.now)).unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .split("\x1b]7501;")
        .skip(1)
        .map(|rest| {
            rest.split_once("\x1b\\")
                .expect("a report is ended by ST")
                .0
                .to_owned()
        })
        .collect()
}

fn opened() -> Rig {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    drop(rig.asked_of_runtime());
    rig
}

#[test]
fn a_run_is_reported_working_then_done_and_no_token_reports_again() {
    let mut rig = opened();
    assert_eq!(frame(&mut rig), [IDLE]);
    rig.send("go");
    assert_eq!(frame(&mut rig), [WORKING]);
    for token in ["a", "b", "c"] {
        rig.core(&delta(token));
        assert!(frame(&mut rig).is_empty(), "a token changes no status");
    }
    rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
    assert_eq!(frame(&mut rig), [DONE]);
    assert!(frame(&mut rig).is_empty(), "a status is reported once");
}

#[test]
fn a_waiting_approval_is_reported_blocked_and_its_answer_working_again() {
    let mut rig = opened();
    rig.send("list the files");
    frame(&mut rig);
    let _answer = ask(&mut rig);
    assert_eq!(frame(&mut rig), [BLOCKED]);
    rig.now += ARMING_MS;
    rig.chat.clock(Mono(rig.now));
    rig.key(Key::char('y'));
    assert_eq!(frame(&mut rig), [WORKING]);
}

#[test]
fn a_run_the_person_stops_is_reported_idle_and_a_cut_or_failed_one_error() {
    let mut rig = opened();
    rig.send("go");
    frame(&mut rig);
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        frame(&mut rig).is_empty(),
        "it works until the run has ended"
    );
    rig.end(Stop::Cancelled);
    assert_eq!(frame(&mut rig), [IDLE]);

    rig.send("again");
    assert_eq!(frame(&mut rig), [WORKING]);
    rig.end(Stop::Length);
    assert_eq!(frame(&mut rig), [FAILED]);

    rig.send("once more");
    assert_eq!(frame(&mut rig), [WORKING]);
    rig.core(&Event::RunFailed {
        refusal: tongs_core::events::Refusal::of(&"connect: the engine went away — start it again"),
    });
    rig.chat
        .run_done(Finish::Returned(Err(RunError::ApprovalTransport {
            detail: "gone".into(),
        })));
    assert_eq!(frame(&mut rig), [FAILED]);
}

#[test]
fn a_queued_message_goes_on_working_with_no_done_between() {
    let mut rig = opened();
    rig.send("first");
    frame(&mut rig);
    rig.typed("second");
    rig.key(Key::plain(KeyCode::Enter));
    frame(&mut rig);
    rig.end(Stop::EndTurn);
    assert_eq!(rig.prompts().len(), 1, "the queued message is sent");
    assert!(
        frame(&mut rig).is_empty(),
        "still working: nothing is reported"
    );
}

// WHY: red against a report that compared only the state each frame found: a host waiting for the second `done` hung.
#[test]
fn a_run_that_begins_and_ends_between_two_frames_is_still_reported_working_and_done() {
    let mut rig = opened();
    frame(&mut rig);
    for _ in 0..3 {
        rig.send("go");
        rig.end(Stop::EndTurn);
        assert_eq!(frame(&mut rig), [WORKING, DONE]);
    }
}

#[test]
fn an_approval_answered_and_its_run_ended_between_two_frames_is_reported_working_before_done() {
    let mut rig = opened();
    rig.send("list the files");
    let _answer = ask(&mut rig);
    assert_eq!(frame(&mut rig), [WORKING, BLOCKED]);
    rig.now += ARMING_MS;
    rig.chat.clock(Mono(rig.now));
    rig.key(Key::char('y'));
    rig.end(Stop::EndTurn);
    assert_eq!(frame(&mut rig), [WORKING, DONE]);
}

#[test]
fn a_refusal_a_run_goes_on_after_is_never_reported_as_its_end() {
    let mut rig = opened();
    rig.send("go");
    frame(&mut rig);
    rig.core(&Event::CompactionStopped {
        refusal: tongs_core::events::Refusal::of(&RunError::SummaryEmpty),
    });
    assert!(frame(&mut rig).is_empty(), "the run goes on");
    rig.end(Stop::EndTurn);
    assert_eq!(frame(&mut rig), [DONE]);
}

fn due_for_compaction() -> Rig {
    let mut rig = opened();
    rig.chat
        .context(Context::of(Some(1_000), CompactAt::DEFAULT));
    rig.send("go");
    rig.core(&turn_ended(reported(900, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
    assert_eq!(frame(&mut rig), [WORKING], "the compaction runs on");
    rig
}

#[test]
fn an_automatic_compaction_that_fails_or_is_stopped_leaves_the_answered_turn_done() {
    let mut failed = due_for_compaction();
    failed.core(&Event::RunFailed {
        refusal: tongs_core::events::Refusal::of(&RunError::SummaryEmpty),
    });
    failed
        .chat
        .run_done(Finish::Returned(Err(RunError::SummaryEmpty)));
    assert_eq!(frame(&mut failed), [DONE]);

    let mut refused_first = due_for_compaction();
    refused_first.core(&Event::CompactionStopped {
        refusal: tongs_core::events::Refusal::of(&RunError::SummaryEmpty),
    });
    refused_first
        .chat
        .run_done(Finish::Returned(Err(RunError::SummaryEmpty)));
    assert_eq!(frame(&mut refused_first), [DONE]);

    let mut stopped = due_for_compaction();
    stopped.key(Key::plain(KeyCode::Esc));
    stopped.end(Stop::Cancelled);
    assert_eq!(frame(&mut stopped), [DONE]);
}

#[test]
fn a_compaction_the_person_asked_for_that_fails_is_reported_error() {
    let mut rig = opened();
    frame(&mut rig);
    rig.typed("/compact");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat
        .run_done(Finish::Returned(Err(RunError::SummaryEmpty)));
    assert_eq!(frame(&mut rig), [WORKING, FAILED]);
}

#[test]
fn another_session_opened_in_the_chat_is_reported_idle() {
    let mut rig = opened();
    rig.send("go");
    rig.end(Stop::EndTurn);
    assert_eq!(frame(&mut rig), [WORKING, DONE]);
    rig.chat.enter(
        session(2),
        Replay::default(),
        Began::New,
        Mono(rig.now),
        Entry::Later,
    );
    drop(rig.asked_of_runtime());
    assert_eq!(frame(&mut rig), [IDLE]);
}

#[test]
fn a_hidden_title_leaves_the_status_reported() {
    let mut rig = Rig::new();
    let hidden = Show::default()
        .set(ShowKey::Title, "false")
        .expect("a row takes false");
    rig.chat.shown(hidden, Vec::new());
    rig.chat.open(opening(Began::New));
    drop(rig.asked_of_runtime());
    assert_eq!(frame(&mut rig), [IDLE]);
    rig.send("go");
    assert_eq!(frame(&mut rig), [WORKING]);
}

fn lent_to_the_editor(rig: &mut Rig) {
    let line = CommandLine::split("ed").expect("readable").expect("a word");
    rig.chat.editor(Editor::Set(Variable::Editor, line));
    rig.key(Key::ctrl('g'));
    assert!(frame(rig).is_empty(), "the editor has the terminal");
}

fn editor_closed(rig: &mut Rig) {
    let now = rig.at();
    rig.chat.wake(
        Wake::Edited {
            outcome: Outcome::Unchanged,
            size: None,
        },
        now,
    );
}

#[test]
fn a_run_that_ends_while_the_editor_is_out_is_reported_as_it_ended_once_the_editor_closes() {
    for (stop, ended) in [
        (Stop::EndTurn, DONE),
        (Stop::Length, FAILED),
        (Stop::Cancelled, IDLE),
    ] {
        let mut rig = opened();
        rig.send("go");
        assert_eq!(frame(&mut rig), [WORKING]);
        lent_to_the_editor(&mut rig);
        rig.end(stop);
        editor_closed(&mut rig);
        assert_eq!(frame(&mut rig), [WORKING, ended]);
    }
}

#[test]
fn a_turn_over_before_the_editor_opened_is_reported_idle_once_the_editor_closes() {
    let mut rig = opened();
    rig.send("go");
    rig.end(Stop::EndTurn);
    assert_eq!(frame(&mut rig), [WORKING, DONE]);
    lent_to_the_editor(&mut rig);
    editor_closed(&mut rig);
    assert_eq!(frame(&mut rig), [IDLE]);
}
