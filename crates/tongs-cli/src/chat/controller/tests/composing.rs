use std::io;

use tongs_core::store::Recalled;
use tongs_core::tools::{Reach, ToolError, WorkFiles};

use super::*;
use crate::config::History;

fn asked(rig: &mut Rig) -> Vec<Action> {
    rig.chat.actions()
}

fn files(found: &[&str]) -> WorkFiles {
    WorkFiles {
        files: found.iter().map(|f| (*f).to_owned()).collect(),
        reach: Reach::Whole,
        not_utf8: 0,
        links: 0,
        specials: 0,
        unreadable: 0,
    }
}

fn count_of(actions: &[Action], what: fn(&Action) -> bool) -> usize {
    actions.iter().filter(|action| what(action)).count()
}

fn is_files(action: &Action) -> bool {
    matches!(action, Action::Files)
}

fn is_read(action: &Action) -> bool {
    matches!(action, Action::ReadHistory)
}

fn remembered(actions: &[Action]) -> Vec<Vec<String>> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Remember { lines } => Some(lines.clone()),
            Action::Prompt { .. }
            | Action::Resume { .. }
            | Action::Compact { .. }
            | Action::Shell { .. }
            | Action::Connect { .. }
            | Action::Branch { .. }
            | Action::Switch { .. }
            | Action::RecordMode { .. }
            | Action::Refresh { .. }
            | Action::List { .. }
            | Action::Open { .. }
            | Action::New
            | Action::Files
            | Action::Memory
            | Action::Server { .. }
            | Action::EditTodo { .. }
            | Action::ReadBranch
            | Action::ReadHistory
            | Action::Bytes(_)
            | Action::Tell(_)
            | Action::Jobs(_)
            | Action::Edit { .. } => None,
        })
        .collect()
}

fn wake(rig: &mut Rig, wake: Wake) {
    let now = rig.at();
    rig.chat.wake(wake, now);
}

#[test]
fn the_history_is_read_once_at_the_start_when_it_is_on_and_never_when_it_is_off() {
    let mut on = Rig::new();
    on.chat.history(History::On);
    let first = asked(&mut on);
    assert_eq!(
        count_of(&first, is_read),
        1,
        "the read is asked at the first pass: {first:?}"
    );
    assert_eq!(count_of(&asked(&mut on), is_read), 0, "and only once");
    let mut off = Rig::new();
    off.chat.history(History::Off);
    assert_eq!(count_of(&asked(&mut off), is_read), 0, "off reads no file");
}

#[test]
fn the_first_at_asks_for_the_files_once_and_the_answer_opens_the_row() {
    let mut rig = Rig::new();
    rig.keyed("see @ma");
    let first = asked(&mut rig);
    assert_eq!(count_of(&first, is_files), 1, "{first:?}");
    assert!(rig.draw().contains("looking at the files"));
    rig.keyed("i");
    assert_eq!(
        count_of(&asked(&mut rig), is_files),
        0,
        "no second walk while one is out"
    );
    wake(
        &mut rig,
        Wake::Files(Ok(files(&["src/main.rs", "docs/a.md"]))),
    );
    let screen = rig.draw();
    assert!(screen.contains("src/main.rs  tab insert  1/1"), "{screen}");
    rig.key(Key::plain(KeyCode::Tab));
    assert!(rig.draw().contains("see src/main.rs"));
}

#[test]
fn a_walk_that_failed_is_a_row_and_the_next_at_walks_again() {
    let mut rig = Rig::new();
    rig.keyed("@a");
    asked(&mut rig);
    let error = ToolError::Io {
        op: "list",
        path: ".".to_owned(),
        kind: io::ErrorKind::PermissionDenied,
    };
    wake(&mut rig, Wake::Files(Err(error)));
    assert!(
        rig.draw().contains("files: io_error: list"),
        "the reason is on screen"
    );
    rig.key(Key::ctrl('u'));
    rig.keyed("@b");
    assert_eq!(
        count_of(&asked(&mut rig), is_files),
        1,
        "a failed list is asked again"
    );
}

#[test]
fn the_memory_command_asks_the_runtime_to_read_the_files_and_the_answer_is_a_listing_or_a_reason() {
    use tongs_core::memory::MemoryError;
    let mut rig = Rig::new();
    rig.typed("/memory");
    rig.key(Key::plain(KeyCode::Enter));
    let asks = asked(&mut rig);
    assert_eq!(
        asks.iter()
            .filter(|action| matches!(action, Action::Memory))
            .count(),
        1,
        "the command asks for one read of the files, off the controller's thread: {asks:?}"
    );
    assert!(
        asks.iter()
            .all(|action| !matches!(action, Action::Prompt { .. })),
        "and sends nothing to the model"
    );
    wake(
        &mut rig,
        Wake::Memory(Ok(
            "notes for this folder: /state/memory/p.md\n- 2026-12-12 use just\n".to_owned(),
        )),
    );
    let screen = rig.draw();
    assert!(
        screen.contains("notes for this folder: /state/memory/p.md")
            && screen.contains("- 2026-12-12 use just"),
        "the listing is in the transcript: {screen}"
    );
    wake(
        &mut rig,
        Wake::Memory(Err(MemoryError::NotText {
            file: "/state/memory/user.md".to_owned(),
        })),
    );
    let screen = rig.draw();
    assert!(
        screen.contains("memory_not_text") && screen.contains("tongs memory --edit"),
        "a file that cannot be read is a row that names it and the way out: {screen}"
    );
}

fn sent_with_actions(rig: &mut Rig, text: &str) -> Vec<Action> {
    rig.typed(text);
    rig.key(Key::plain(KeyCode::Enter));
    let actions = asked(rig);
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    rig.core(&Event::TurnStarted { turn: 1 });
    actions
}

#[test]
fn each_prompt_sent_goes_to_the_history_in_order_and_nothing_goes_when_it_is_off() {
    let mut on = Rig::new();
    on.chat.history(History::On);
    asked(&mut on);
    let sent = sent_with_actions(&mut on, "first");
    assert_eq!(remembered(&sent), [["first".to_owned()]], "{sent:?}");
    on.end(Stop::EndTurn);
    asked(&mut on);
    let sent = sent_with_actions(&mut on, "second");
    assert_eq!(
        remembered(&sent),
        [["second".to_owned()]],
        "each drain is the lines sent since the last one, oldest first: {sent:?}"
    );
    let mut off = Rig::new();
    off.chat.history(History::Off);
    asked(&mut off);
    let sent = sent_with_actions(&mut off, "private");
    assert!(remembered(&sent).is_empty(), "off writes nothing: {sent:?}");
}

#[test]
fn a_shell_line_and_a_model_switch_go_to_the_history_as_typed_beside_the_action_that_runs_them() {
    let mut shell = Rig::new();
    shell.chat.history(History::On);
    asked(&mut shell);
    shell.typed("!ls");
    shell.key(Key::plain(KeyCode::Enter));
    let sent = asked(&mut shell);
    assert!(
        sent.iter()
            .any(|action| matches!(action, Action::Shell { command, .. } if command == "ls")),
        "the command is run without its `!`: {sent:?}"
    );
    assert_eq!(
        remembered(&sent),
        [["!ls".to_owned()]],
        "and the history keeps the line as typed, so Up brings back the command: {sent:?}"
    );
    let mut switch = Rig::new();
    switch.chat.history(History::On);
    switch.chat.engines(
        ["fast", "zai"].map(Engine::named).to_vec(),
        Some("fast".to_owned()),
    );
    asked(&mut switch);
    switch.typed("/model zai");
    switch.key(Key::plain(KeyCode::Enter));
    let sent = asked(&mut switch);
    assert!(
        sent.iter()
            .any(|action| matches!(action, Action::Connect { engine, .. } if engine == "zai")),
        "the switch connects to the engine named: {sent:?}"
    );
    assert_eq!(
        remembered(&sent),
        [["/model zai".to_owned()]],
        "and the command that ran is a line the history recalls: {sent:?}"
    );
}

#[test]
fn the_prompts_read_back_are_what_up_recalls_and_a_skipped_line_is_a_row() {
    let mut rig = Rig::new();
    rig.chat.history(History::On);
    asked(&mut rig);
    wake(
        &mut rig,
        Wake::History(Ok(Recalled {
            entries: vec!["old one".to_owned(), "old two".to_owned()],
            unreadable: 1,
        })),
    );
    let screen = rig.draw();
    assert!(
        screen.contains("1 line of the prompt history could not be read")
            && screen.contains("(history_unreadable)")
            && !screen.contains("history_unreadable:"),
        "words first, the name last (RE-PIN 2026-12-16: the row led with the name):\n{screen}"
    );
    rig.key(Key::plain(KeyCode::Up));
    let recalled = rig.draw();
    assert!(recalled.contains("› old two"), "{recalled:?}");
    rig.key(Key::ctrl('r'));
    rig.keyed("one");
    let searched = rig.draw();
    assert!(
        searched.contains("old one"),
        "the search reaches what an earlier chat sent: {searched:?}"
    );
}

#[test]
fn a_write_that_kept_every_prompt_is_silent_and_one_that_dropped_a_long_one_is_a_row() {
    let mut rig = Rig::new();
    wake(&mut rig, Wake::Remembered(Ok(0)));
    let quiet = rig.draw();
    assert!(!quiet.contains("history_not_saved"), "{quiet}");
    wake(&mut rig, Wake::Remembered(Ok(1)));
    let row = rig.draw();
    let row = row.replace('\n', " ");
    assert!(
        row.contains("the history did not take 1 prompt over 4096 bytes")
            && row.contains("(history_not_saved)")
            && !row.contains("history_not_saved:"),
        "words first, the name last (RE-PIN 2026-12-16: the row led with the name): {row:?}"
    );
}

#[test]
fn up_pressed_while_the_earlier_prompts_are_being_read_says_so_and_is_not_applied_when_they_land() {
    let mut rig = Rig::new();
    rig.chat.history(History::On);
    asked(&mut rig);
    rig.key(Key::plain(KeyCode::Up));
    let waiting = rig.draw();
    assert!(
        waiting.contains("reading earlier prompts…"),
        "a key that finds nothing yet is answered on screen, not by silence: {waiting}"
    );
    assert!(
        !waiting.contains('\u{7}'),
        "and it is not a bell for a history that is not empty, only not read"
    );
    wake(
        &mut rig,
        Wake::History(Ok(Recalled {
            entries: vec!["old one".to_owned(), "old two".to_owned()],
            unreadable: 0,
        })),
    );
    let landed = rig.draw();
    assert!(
        !landed.contains("reading earlier prompts…"),
        "the row is gone once the read landed: {landed}"
    );
    assert!(
        !landed.contains("old two"),
        "the Up that came before the read is not applied when it lands, so nothing moves under the person: {landed}"
    );
    rig.key(Key::plain(KeyCode::Up));
    assert!(
        rig.draw().contains("› old two"),
        "a new Up now recalls the newest"
    );
}

#[test]
fn a_history_that_could_not_be_read_ends_the_reading_row_and_says_why_once() {
    let mut rig = Rig::new();
    rig.chat.history(History::On);
    asked(&mut rig);
    rig.key(Key::plain(KeyCode::Up));
    assert!(rig.draw().contains("reading earlier prompts…"));
    let error = tongs_core::store::StoreError::Io {
        op: tongs_core::store::StoreOp::ReadHistory,
        path: "history".into(),
        source: io::Error::from(io::ErrorKind::PermissionDenied),
    };
    wake(&mut rig, Wake::History(Err(error)));
    let screen = rig.draw();
    assert!(
        !screen.contains("reading earlier prompts…"),
        "a read that failed is no longer being read: {screen}"
    );
    assert!(
        screen.contains("cannot read the prompt history") && screen.contains("(io)"),
        "the reason is a row, words first and the name last (RE-PIN 2026-12-16): {screen}"
    );
    rig.key(Key::plain(KeyCode::Up));
    assert!(
        !rig.draw().contains("reading earlier prompts…"),
        "and a later Up does not claim a read is out"
    );
}

#[test]
fn a_held_enter_beside_an_open_row_is_a_new_line_and_never_writes_the_path() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.keyed("see @ma");
    asked(&mut rig);
    wake(&mut rig, Wake::Files(Ok(files(&["src/main.rs"]))));
    assert!(
        rig.draw().contains("src/main.rs  tab insert"),
        "the row is open"
    );
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.key(Key::plain(KeyCode::Enter));
    rig.keyed("X");
    rig.chat.move_done(Err(SessionError::Locked {
        session: session(1),
        holder: None,
    }));
    drop(rig.chat.actions());
    let screen = rig.draw();
    assert!(
        screen.contains("see @ma"),
        "the word stays as it was typed: {screen}"
    );
    assert!(
        !screen.contains("see src/main.rs"),
        "the held Enter did not write the path: {screen}"
    );
    assert!(
        screen
            .lines()
            .any(|line| line.trim_start_matches(['›', ' ']) == "X"),
        "it made a new line where text followed it: {screen}"
    );
}

#[test]
fn a_second_ctrl_c_while_a_stop_lands_ends_the_chat_even_with_a_search_open() {
    let mut rig = Rig::new();
    let cancel = rig.send("go");
    rig.key(Key::ctrl('c'));
    assert!(
        cancel.is_cancelled(),
        "the first Ctrl-C asks the run to stop"
    );
    rig.key(Key::ctrl('r'));
    assert!(
        rig.draw().contains("search"),
        "a search is open while the stop lands"
    );
    rig.key(Key::ctrl('c'));
    assert_eq!(
        rig.chat.ending(),
        None,
        "the second Ctrl-C ends the chat once the run has ended, not before"
    );
    rig.core(&cancelled_turn());
    rig.end(Stop::Cancelled);
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Ok),
        "the open search did not take the Ctrl-C: it is the force quit, the same as with none open"
    );
}
