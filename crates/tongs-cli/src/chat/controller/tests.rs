use std::sync::Arc;

use tokio::sync::oneshot;
use tongs_core::engine::{CancellationToken, EngineId, ModelName};
use tongs_core::entry::Ended;
use tongs_core::events::{Event, RunStart, TurnEnd};
use tongs_core::ids::SessionId;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::{RunError, Stop};
use tongs_core::tools::Decision;
use tongs_tui::{Config, Depth, Key, KeyCode, Mono, Motion, Msg, Theme};

use super::{Action, Controller, FRAME_MS};
use crate::chat::approver::Ask;
use crate::chat::map::Now;
use crate::chat::tests::fixtures::{asked, planned, reported, run_end, turn_ended};
use crate::chat::tests::screen::Screen;
use crate::exit::Exit;

const COLS: u16 = 80;
const ROWS: u16 = 24;

/// A controller on an 80×24 terminal, its screen, and the clock the test moves.
struct Rig {
    chat: Controller,
    screen: Screen,
    now: u64,
}

impl Rig {
    fn new() -> Self {
        let mut chat = Controller::new(Config {
            cols: COLS,
            rows: ROWS,
            theme: Theme::Dark,
            depth: Depth::Ansi16,
            motion: Motion::Reduced,
        });
        chat.clock(Mono(1));
        Self {
            chat,
            screen: Screen::new(COLS, ROWS),
            now: 1,
        }
    }

    fn at(&self) -> Now {
        Now {
            mono: Mono(self.now),
            unix: 1_000_000 + self.now,
        }
    }

    /// Moves the clock past the frame cap and draws what changed.
    fn draw(&mut self) -> String {
        self.now += FRAME_MS + 1;
        self.chat.clock(Mono(self.now));
        if let Some(bytes) = self.chat.frame(Mono(self.now)) {
            self.screen.feed(&bytes);
        }
        self.screen.text()
    }

    fn key(&mut self, key: Key) {
        self.chat.input(Msg::Key(key));
    }

    fn typed(&mut self, text: &str) {
        self.chat.input(Msg::Paste { text: text.into() });
    }

    fn core(&mut self, event: &Event) {
        let now = self.at();
        self.chat.core(event, now);
    }

    /// The prompts the controller asked to run since the last call, with their tokens.
    fn prompts(&mut self) -> Vec<(String, CancellationToken)> {
        self.chat
            .actions()
            .into_iter()
            .filter_map(|action| match action {
                Action::Prompt { text, cancel } => Some((text, cancel)),
                Action::Bytes(_) => None,
            })
            .collect()
    }

    /// Types `text`, sends it, and returns the token of the run it started.
    fn send(&mut self, text: &str) -> CancellationToken {
        self.typed(text);
        self.key(Key::plain(KeyCode::Enter));
        let mut prompts = self.prompts();
        assert_eq!(prompts.len(), 1, "one prompt starts a run: {prompts:?}");
        let (sent, cancel) = prompts.remove(0);
        assert_eq!(sent, text, "the prompt is the text typed");
        self.core(&Event::RunStarted {
            how: RunStart::Prompt,
            engine: engine(),
        });
        self.core(&Event::TurnStarted { turn: 1 });
        cancel
    }

    /// The run ends as the core ends one: its last events, then its future's result.
    fn end(&mut self, stop: Stop) {
        self.core(&Event::RunEnded { stop, turns: 1 });
        self.chat.run_done(Some(&Ok(run_end(stop))));
    }
}

fn engine() -> EngineId {
    EngineId {
        backend: "fake".into(),
        served_model: ModelName::new("m"),
        fingerprint: "unknown".into(),
    }
}

fn delta(text: &str) -> Event {
    Event::TextDelta {
        text: Arc::from(text),
    }
}

fn answered() -> TurnEnd {
    TurnEnd::Answered {
        finish: Some("stop".into()),
    }
}

fn cancelled_turn() -> Event {
    turn_ended(
        Usage {
            reused: Reused::NotReported,
            completion: None,
        },
        Verdict::NotReported,
        TurnEnd::Partial {
            ended: Ended::Cancelled,
        },
    )
}

#[test]
fn enter_sends_and_the_answer_and_its_meter_reach_the_scrollback() {
    let mut rig = Rig::new();
    rig.send("hello");
    rig.core(&delta("Hi there, "));
    rig.core(&delta("friend."));
    rig.core(&turn_ended(
        reported(120, 100),
        Verdict::NoFloor,
        answered(),
    ));
    rig.end(Stop::EndTurn);
    let text = rig.draw();
    assert!(text.contains("hello"), "the prompt is echoed:\n{text}");
    assert!(
        text.contains("Hi there, friend."),
        "the answer is on screen:\n{text}"
    );
    assert!(text.contains("100"), "the reused count is shown:\n{text}");
    assert!(!rig.chat.running(), "the run is over");
}

#[test]
fn esc_cancels_the_running_turn_by_its_token_and_the_partial_answer_stays_marked() {
    let mut rig = Rig::new();
    let cancel = rig.send("tell me a story");
    rig.core(&delta("Once upon"));
    rig.key(Key::plain(KeyCode::Esc));
    assert!(cancel.is_cancelled(), "Esc fires the run's token");
    assert!(
        rig.chat.running(),
        "the run is on until the core says it ended"
    );
    rig.core(&cancelled_turn());
    rig.end(Stop::Cancelled);
    let text = rig.draw();
    assert!(
        text.contains("Once upon"),
        "the partial answer stays:\n{text}"
    );
    assert!(
        text.contains("cancelled: the answer so far is kept as it was"),
        "and is marked:\n{text}"
    );
}

#[test]
fn a_message_typed_during_a_turn_is_sent_when_the_turn_ends_by_itself() {
    let mut rig = Rig::new();
    rig.send("first");
    rig.typed("second");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(rig.prompts().is_empty(), "nothing starts while a run is on");
    rig.core(&delta("one"));
    rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
    let prompts = rig.prompts();
    assert_eq!(
        prompts
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>(),
        ["second"],
        "the queued message goes when the run ends"
    );
}

#[test]
fn a_cancel_leaves_a_queued_message_in_the_composer_unsent() {
    let mut rig = Rig::new();
    rig.send("first");
    rig.typed("second thoughts");
    rig.key(Key::plain(KeyCode::Enter));
    rig.key(Key::plain(KeyCode::Esc));
    rig.core(&cancelled_turn());
    rig.end(Stop::Cancelled);
    assert!(rig.prompts().is_empty(), "a cancel sends nothing");
    let text = rig.draw();
    let last = text
        .lines()
        .rev()
        .find(|line| line.contains("second thoughts"));
    assert!(last.is_some(), "the text waits in the composer:\n{text}");
    rig.key(Key::plain(KeyCode::Enter));
    assert_eq!(rig.prompts().len(), 1, "and Enter sends it");
}

#[test]
fn a_failed_run_leaves_a_queued_message_in_the_composer_unsent() {
    let mut rig = Rig::new();
    rig.send("first");
    rig.typed("second");
    rig.key(Key::plain(KeyCode::Enter));
    rig.core(&Event::RunFailed {
        refusal: tongs_core::events::Refusal::of(&"connect: the engine went away — start it again"),
    });
    rig.chat.run_done(Some(&Err(RunError::ApprovalTransport {
        detail: "gone".into(),
    })));
    assert!(rig.prompts().is_empty(), "a failure sends nothing");
    let text = rig.draw();
    assert!(
        text.contains("connect: the engine went away"),
        "the failure is named:\n{text}"
    );
    assert!(
        text.lines().rev().any(|line| line.contains("second")),
        "the text waits in the composer:\n{text}"
    );
}

/// Shows the call's prompt, and returns the approver's half of the question.
fn ask(rig: &mut Rig) -> oneshot::Receiver<Decision> {
    rig.core(&planned("c1", "ls"));
    rig.core(&asked("c1", "ls"));
    let (reply, answer) = oneshot::channel();
    rig.chat.ask(Ask { reply });
    assert!(rig.chat.facts().asking, "the prompt holds the keys");
    answer
}

#[test]
fn an_approval_is_answered_by_its_keys_once_always_or_rejected() {
    for (key, expected) in [
        (Key::char('y'), Decision::AllowOnce),
        (Key::plain(KeyCode::Enter), Decision::AllowOnce),
        (Key::char('a'), Decision::AllowAlways),
        (
            Key::char('n'),
            Decision::RejectOnce {
                why: super::REJECTED.into(),
            },
        ),
        (
            Key::plain(KeyCode::Esc),
            Decision::RejectOnce {
                why: super::REJECTED.into(),
            },
        ),
    ] {
        let mut rig = Rig::new();
        let cancel = rig.send("list the files");
        let mut answer = ask(&mut rig);
        let text = rig.draw();
        assert!(text.contains("ls"), "the prompt shows the command:\n{text}");
        rig.key(Key::char('x'));
        assert!(answer.try_recv().is_err(), "another key does not answer");
        rig.key(key);
        assert_eq!(answer.try_recv().ok(), Some(expected.clone()), "{key:?}");
        assert!(!cancel.is_cancelled(), "{key:?} does not cancel the turn");
        assert!(!rig.chat.facts().asking, "the keys go back to the composer");
    }
}

#[test]
fn a_decision_made_before_the_approvers_question_arrives_is_kept_for_it() {
    let mut rig = Rig::new();
    rig.send("list");
    rig.core(&planned("c1", "ls"));
    rig.core(&asked("c1", "ls"));
    rig.key(Key::char('y'));
    let (reply, mut answer) = oneshot::channel();
    rig.chat.ask(Ask { reply });
    assert_eq!(
        answer.try_recv().ok(),
        Some(Decision::AllowOnce),
        "answered on arrival"
    );
}

#[test]
fn ctrl_c_cancels_then_a_second_quits_once_the_run_has_ended() {
    let mut rig = Rig::new();
    let cancel = rig.send("go");
    rig.key(Key::ctrl('c'));
    assert!(cancel.is_cancelled(), "the first cancels");
    assert_eq!(rig.chat.ending(), None, "and does not quit");
    rig.key(Key::ctrl('c'));
    assert_eq!(rig.chat.ending(), None, "the second waits for the run");
    rig.core(&cancelled_turn());
    rig.end(Stop::Cancelled);
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Ok),
        "and quits when it has ended"
    );
}

#[test]
fn ctrl_d_on_an_empty_composer_quits_and_a_signal_quits_with_its_own_exit() {
    let mut rig = Rig::new();
    rig.typed("draft");
    rig.key(Key::ctrl('d'));
    assert_eq!(
        rig.chat.ending(),
        None,
        "Ctrl-D with text in the composer does not quit"
    );
    rig.key(Key::ctrl('c'));
    rig.key(Key::ctrl('d'));
    assert_eq!(rig.chat.ending(), Some(Exit::Ok), "on an empty one it does");

    let mut rig = Rig::new();
    let cancel = rig.send("go");
    rig.chat.signal(Exit::Terminated);
    assert!(cancel.is_cancelled(), "a signal cancels the run first");
    assert_eq!(rig.chat.ending(), None, "and waits for it");
    rig.end(Stop::Cancelled);
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Terminated),
        "then ends with the signal's exit"
    );
}

#[test]
fn a_run_refused_before_it_began_is_a_named_row_and_the_chat_goes_on() {
    let mut rig = Rig::new();
    rig.typed("hello");
    rig.key(Key::plain(KeyCode::Enter));
    assert_eq!(rig.prompts().len(), 1, "started");
    rig.chat.run_done(Some(&Err(RunError::Busy {
        session: "0123456789abcdef0123456789abcdef"
            .parse::<SessionId>()
            .unwrap(),
    })));
    let text = rig.draw();
    assert!(
        text.contains("busy: a run is on in session"),
        "named:\n{text}"
    );
    assert!(!rig.chat.running(), "the chat takes a new message");
}

#[test]
fn a_burst_of_deltas_is_one_frame_and_the_next_waits_for_the_frame_cap() {
    let mut rig = Rig::new();
    rig.send("count");
    rig.draw();
    for n in 0..50 {
        rig.core(&delta(&format!("{n} ")));
    }
    let now = Mono(rig.now + FRAME_MS + 1);
    assert!(rig.chat.frame(now).is_some(), "the burst draws once");
    rig.core(&delta("more"));
    assert!(
        rig.chat.frame(now).is_none(),
        "the next delta in the same frame time waits"
    );
    assert_eq!(
        rig.chat.wait(now),
        Some(FRAME_MS),
        "until one frame's time has passed"
    );
}
