use super::*;
use tongs_core::entry::{CommandEnd, CommandEntry};
use tongs_core::run::CommandOutcome;

use crate::chat::engines::Connected;

fn runtime_asks(rig: &mut Rig) -> Vec<String> {
    rig.asked_of_runtime()
        .into_iter()
        .filter_map(|action| match action {
            Action::Prompt { text, .. } => Some(format!("prompt {text}")),
            Action::Shell { command, .. } => Some(format!("shell {command}")),
            Action::Connect { engine, .. } => Some(format!("connect {engine}")),
            Action::Compact { .. } => Some("compact".to_owned()),
            Action::Resume { .. }
            | Action::Refresh { .. }
            | Action::Branch { .. }
            | Action::Switch { .. }
            | Action::RecordMode { .. }
            | Action::List { .. }
            | Action::Open { .. }
            | Action::New
            | Action::Files
            | Action::Memory
            | Action::Server { .. }
            | Action::EditTodo { .. }
            | Action::ReadBranch
            | Action::ReadHistory
            | Action::Remember { .. }
            | Action::Edit { .. }
            | Action::Tell(_)
            | Action::Jobs(_)
            | Action::Bytes(_) => None,
        })
        .collect()
}

fn sent(rig: &mut Rig, line: &str) {
    rig.typed(line);
    rig.key(Key::plain(KeyCode::Enter));
}

fn started(rig: &mut Rig) {
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    rig.core(&Event::TurnStarted { turn: 1 });
}

fn run_end_drawn(rig: &mut Rig) {
    rig.core(&Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    });
}

fn run_returns(rig: &mut Rig) {
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
}

fn ran(command: &str, ended: CommandEnd) -> CommandOutcome {
    CommandOutcome {
        entry: CommandEntry {
            command: command.to_owned(),
            ended,
            output: format!("{command} said hi\n"),
        },
        stopped_background: false,
    }
}

fn queued_behind_a_turn(lines: &[&str]) -> (Rig, CancellationToken) {
    let mut rig = Rig::with_tree(Shown::default());
    rig.chat.engines(
        ["fast", "zai"].map(Engine::named).to_vec(),
        Some("fast".to_owned()),
    );
    let run = rig.send("first");
    for line in lines {
        sent(&mut rig, line);
    }
    (rig, run)
}

fn composer_of(text: &str) -> Option<&str> {
    text.lines()
        .rev()
        .find_map(|row| row.trim_start().strip_prefix("› "))
        .map(str::trim_end)
}

#[test]
fn a_shell_line_queued_behind_a_turn_waits_for_the_run_to_return_and_then_runs() {
    let (mut rig, _run) = queued_behind_a_turn(&["!ls"]);
    run_end_drawn(&mut rig);
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "the session is still the run's until its future returns: nothing starts under it"
    );
    let text = rig.draw();
    assert!(
        !text.contains("busy"),
        "a line the person queued is not refused because the run's task is a moment behind its last event:\n{text}"
    );
    run_returns(&mut rig);
    assert_eq!(
        runtime_asks(&mut rig),
        ["shell ls"],
        "the line goes once the run has returned, once"
    );
    assert_eq!(
        rig.chat.out.turn(),
        Turn::Running,
        "and the chat is in the command's phase: Esc stops it"
    );
}

#[test]
fn a_queue_of_messages_and_shell_lines_goes_in_the_order_typed_each_after_the_one_before_it_ended()
{
    let (mut rig, _run) = queued_behind_a_turn(&["second", "!one", "third", "!two"]);
    rig.end(Stop::EndTurn);
    assert_eq!(
        runtime_asks(&mut rig),
        ["prompt second"],
        "the first line goes when the run ends and nothing behind it starts early"
    );
    started(&mut rig);
    rig.end(Stop::EndTurn);
    assert_eq!(
        runtime_asks(&mut rig),
        ["shell one"],
        "the shell line goes when the message before it has ended, after its run has returned"
    );
    rig.chat.shell_done(Finish::Returned(Ok(ran(
        "one",
        CommandEnd::Exited { code: 0 },
    ))));
    assert_eq!(
        runtime_asks(&mut rig),
        ["prompt third"],
        "the message after a command goes when the command has ended"
    );
    started(&mut rig);
    rig.end(Stop::EndTurn);
    assert_eq!(
        runtime_asks(&mut rig),
        ["shell two"],
        "and the last line goes after the message before it"
    );
    rig.chat.shell_done(Finish::Returned(Ok(ran(
        "two",
        CommandEnd::Exited { code: 0 },
    ))));
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "four lines were sent and four went: nothing is left to go"
    );
    let text = rig.draw();
    assert!(
        !text.contains("busy") && !text.contains("not_sent"),
        "no line was refused or lost:\n{text}"
    );
    assert_eq!(rig.chat.out.turn(), Turn::Idle, "the chat is idle again");
}

#[test]
fn a_command_queued_behind_a_command_goes_when_the_first_has_ended() {
    let mut rig = Rig::with_tree(Shown::default());
    sent(&mut rig, "!one");
    assert_eq!(
        runtime_asks(&mut rig),
        ["shell one"],
        "nothing runs: it starts"
    );
    sent(&mut rig, "!two");
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "a second line waits for the first"
    );
    rig.chat.shell_done(Finish::Returned(Ok(ran(
        "one",
        CommandEnd::Exited { code: 0 },
    ))));
    assert_eq!(
        runtime_asks(&mut rig),
        ["shell two"],
        "and goes when the first has ended"
    );
}

#[test]
fn a_slash_command_typed_behind_a_turn_is_never_queued_but_refused_by_name_and_kept_in_the_composer()
 {
    for (line, then) in [("/compact", "compact"), ("/model zai", "connect zai")] {
        let (mut rig, _run) = queued_behind_a_turn(&["second", "!ls"]);
        sent(&mut rig, line);
        let text = rig.draw();
        assert!(
            text.contains("needs no turn running"),
            "{line}: it is refused by name while a turn runs:\n{text}"
        );
        assert_eq!(
            composer_of(&text),
            Some(line),
            "{line}: and the line stays in the composer as typed, queued nowhere"
        );
        rig.end(Stop::EndTurn);
        assert_eq!(
            runtime_asks(&mut rig),
            ["prompt second"],
            "{line}: the queue goes without it, in order"
        );
        started(&mut rig);
        rig.end(Stop::EndTurn);
        assert_eq!(
            runtime_asks(&mut rig),
            ["shell ls"],
            "{line}: the shell line is next"
        );
        rig.chat.shell_done(Finish::Returned(Ok(ran(
            "ls",
            CommandEnd::Exited { code: 0 },
        ))));
        assert_eq!(
            runtime_asks(&mut rig),
            Vec::<String>::new(),
            "{line}: and nothing else was sent"
        );
        rig.key(Key::plain(KeyCode::Enter));
        assert_eq!(
            runtime_asks(&mut rig),
            [then],
            "{line}: it runs when the person sends it again, with nothing running"
        );
    }
}

#[test]
fn a_model_switch_typed_once_the_turn_s_end_is_drawn_waits_for_the_run_to_return_and_then_connects()
{
    let (mut rig, _run) = queued_behind_a_turn(&[]);
    run_end_drawn(&mut rig);
    command(&mut rig, "/model zai");
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "the session is still the run's: no connection starts under it"
    );
    let text = rig.draw();
    assert!(
        !text.contains("busy"),
        "the screen shows nothing running, so the switch is not refused:\n{text}"
    );
    run_returns(&mut rig);
    assert_eq!(
        runtime_asks(&mut rig),
        ["connect zai"],
        "the connection starts when the run has returned, once"
    );
    rig.chat.connected(Finish::Returned(Connected::Stopped));
    assert_eq!(rig.chat.out.turn(), Turn::Idle, "and its phase ends");
}

#[test]
fn a_shell_line_queued_behind_a_run_whose_end_events_were_lost_goes_when_the_run_returns() {
    let (mut rig, _run) = queued_behind_a_turn(&["!ls"]);
    run_returns(&mut rig);
    assert_eq!(
        runtime_asks(&mut rig),
        ["shell ls"],
        "the turn ends at the run's return, and the line goes at once, not refused"
    );
    let text = rig.draw();
    assert!(
        !text.contains("busy"),
        "the line the queue sent was not refused:\n{text}"
    );
}

#[test]
fn esc_on_a_shell_line_that_waits_for_the_run_drops_it_and_gives_the_lines_behind_it_back() {
    let (mut rig, run) = queued_behind_a_turn(&["!ls", "second"]);
    run_end_drawn(&mut rig);
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        !run.is_cancelled(),
        "the run's turn is over on screen: Esc has the held line to drop and nothing to stop"
    );
    assert!(
        !rig.chat.ui.state().is_running(),
        "the stop is drawn at once, not when the run returns:\n{}",
        rig.draw()
    );
    let text = rig.draw();
    assert!(
        text.contains("stopped") && !text.contains("busy"),
        "the held line's turn ended as stopped, as for a message that waits to start:\n{text}"
    );
    assert_eq!(
        composer_of(&text),
        Some("second"),
        "what was queued behind it is back in the composer, unsent"
    );
    run_returns(&mut rig);
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "the person stopped it before it ran: nothing is asked of the session"
    );
    assert_eq!(rig.chat.out.turn(), Turn::Idle, "and the chat is idle");
}

#[test]
fn esc_after_the_run_returned_stops_the_started_shell_line_and_gives_the_lines_behind_it_back() {
    let (mut rig, _run) = queued_behind_a_turn(&["!ls", "second"]);
    run_end_drawn(&mut rig);
    run_returns(&mut rig);
    drop(rig.prompts());
    let (command, cancel) = rig.shells.remove(0);
    assert_eq!(command, "ls", "the line started when the run returned");
    rig.key(Key::plain(KeyCode::Esc));
    assert!(cancel.is_cancelled(), "Esc stops the command by its token");
    rig.chat
        .shell_done(Finish::Returned(Ok(ran("ls", CommandEnd::Cancelled))));
    let text = rig.draw();
    assert_eq!(
        composer_of(&text),
        Some("second"),
        "what was queued behind the command is back in the composer, unsent:\n{text}"
    );
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "and nothing else was sent"
    );
}

#[test]
fn a_quit_while_a_shell_line_waits_for_the_run_ends_the_chat_when_the_run_returns_and_the_row_says_it_was_not_run()
 {
    let (mut rig, run) = queued_behind_a_turn(&["!ls"]);
    run_end_drawn(&mut rig);
    rig.signal(Exit::Terminated);
    assert!(run.is_cancelled(), "the quit fires the run's token");
    assert_eq!(
        rig.chat.ending(),
        None,
        "the chat waits for the run to return, so the journal is whole"
    );
    run_returns(&mut rig);
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Terminated),
        "the chat ends when the run has returned"
    );
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "and the line that waited is not started"
    );
    let text = rig.draw();
    assert!(
        text.contains("not_sent"),
        "a row says the line was never sent:\n{text}"
    );
}

#[test]
fn a_quit_after_the_run_returned_stops_the_started_shell_line_and_ends_the_chat_with_it() {
    let (mut rig, _run) = queued_behind_a_turn(&["!ls"]);
    run_end_drawn(&mut rig);
    run_returns(&mut rig);
    drop(rig.prompts());
    let (_, cancel) = rig.shells.remove(0);
    rig.signal(Exit::Terminated);
    assert!(cancel.is_cancelled(), "the quit stops the command");
    assert_eq!(
        rig.chat.ending(),
        None,
        "the chat waits for its process group"
    );
    rig.chat
        .shell_done(Finish::Returned(Ok(ran("ls", CommandEnd::Cancelled))));
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
}

#[test]
fn a_quit_while_a_model_switch_waits_for_the_run_ends_the_chat_when_the_run_returns_and_connects_nothing()
 {
    let (mut rig, run) = queued_behind_a_turn(&[]);
    run_end_drawn(&mut rig);
    command(&mut rig, "/model zai");
    rig.signal(Exit::Terminated);
    assert!(run.is_cancelled(), "the quit fires the run's token");
    run_returns(&mut rig);
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "the switch that waited is not started"
    );
    let text = rig.draw();
    assert!(
        text.contains("not_sent"),
        "a row says it was never sent:\n{text}"
    );
}

#[test]
fn esc_on_a_model_switch_that_waits_for_the_run_drops_it_and_the_chat_stays_on_its_engine() {
    let (mut rig, run) = queued_behind_a_turn(&[]);
    run_end_drawn(&mut rig);
    command(&mut rig, "/model zai");
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        !run.is_cancelled(),
        "the run's turn is over on screen: Esc has the held switch to drop and nothing to stop"
    );
    assert!(
        !rig.chat.ui.state().is_running(),
        "the stop is drawn at once, not when the run returns:\n{}",
        rig.draw()
    );
    run_returns(&mut rig);
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "the person stopped it before it was asked: nothing connects"
    );
    let text = rig.draw();
    assert!(
        text.contains("stopped") && !text.contains("busy"),
        "its turn ended as stopped:\n{text}"
    );
    command(&mut rig, "/model");
    let text = rig.draw();
    assert!(
        text.contains("  ▸ fast  m  in use"),
        "and the chat is on the engine it was on:\n{text}"
    );
}

#[test]
fn a_turn_that_ends_in_a_refusal_gives_a_queued_shell_line_back_as_typed_and_runs_nothing() {
    let (mut rig, _run) = queued_behind_a_turn(&["!ls", "second"]);
    rig.core(&Event::RunFailed {
        refusal: tongs_core::events::Refusal::of(&"connect: the engine went away — start it again"),
    });
    rig.chat
        .run_done(Finish::Returned(Err(RunError::ApprovalTransport {
            detail: "gone".into(),
        })));
    assert_eq!(
        runtime_asks(&mut rig),
        Vec::<String>::new(),
        "a failure sends nothing: neither the command nor the message behind it"
    );
    let text = rig.draw();
    assert!(
        text.contains("the engine went away — start it again (connect)") && !text.contains("busy"),
        "the failure is named and is the only refusal:\n{text}"
    );
    assert_eq!(
        composer_of(&text),
        Some("!ls"),
        "the composer holds the command with its `!`, as typed"
    );
    let below = text
        .lines()
        .skip_while(|row| !row.contains("› !ls"))
        .nth(1)
        .map(str::trim);
    assert_eq!(
        below,
        Some("second"),
        "and the message queued behind it is on the row below, unsent:\n{text}"
    );
}

fn woken(rig: &mut Rig) -> usize {
    rig.asked_of_runtime()
        .iter()
        .filter(|action| matches!(action, Action::Resume { woken: true, .. }))
        .count()
}

#[test]
fn a_model_jobs_end_wakes_an_idle_chat_once_and_waits_behind_a_draft_or_a_turn() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.typed("half");
    rig.chat.job_ended(1);
    assert_eq!(
        woken(&mut rig),
        0,
        "nothing starts under the person's typing"
    );
    rig.key(Key::ctrl('u'));
    let run = rig.send("first");
    rig.chat.job_ended(1);
    assert_eq!(woken(&mut rig), 0, "and nothing starts under the turn");
    drop(run);
    rig.end(Stop::EndTurn);
    rig.asked_of_runtime();
    rig.chat.job_ended(1);
    rig.chat.job_ended(1);
    assert_eq!(
        woken(&mut rig),
        1,
        "an idle chat with an empty composer wakes, once while the woken turn runs"
    );
}

#[test]
fn a_woken_turn_that_failed_before_it_told_the_note_does_not_start_again_for_the_same_news() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.chat.job_ended(1);
    assert_eq!(woken(&mut rig), 1, "the news wakes the chat");
    rig.chat.run_done(Finish::Returned(Err(RunError::Busy {
        session: "0123456789abcdef0123456789abcdef"
            .parse::<SessionId>()
            .unwrap(),
    })));
    rig.chat.job_ended(1);
    assert_eq!(
        woken(&mut rig),
        0,
        "the same news does not start a second turn"
    );
    rig.chat.job_ended(2);
    assert_eq!(
        woken(&mut rig),
        1,
        "a later job's end does, even when the first was told between two looks"
    );
}

fn letters_sent(rig: &mut Rig) -> Vec<String> {
    rig.prompts().into_iter().map(|(text, _)| text).collect()
}

#[test]
fn a_letter_starts_a_turn_over_a_draft_and_leaves_the_draft_and_the_next_waits_for_its_end() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.chat.post.arrived("letter 1".to_owned());
    rig.chat.post.arrived("letter 2".to_owned());
    rig.typed("half");
    rig.chat.letter_due();
    rig.chat.letter_due();
    assert_eq!(letters_sent(&mut rig), ["letter 1"], "one letter, one turn");
    assert!(
        rig.draw().contains("› half"),
        "the person's draft is still in the composer"
    );
    rig.core(&Event::TurnStarted { turn: 1 });
    rig.end(Stop::EndTurn);
    rig.asked_of_runtime();
    rig.chat.letter_due();
    assert_eq!(letters_sent(&mut rig), ["letter 2"]);
}
