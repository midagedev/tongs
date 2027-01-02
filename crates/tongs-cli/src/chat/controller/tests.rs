use std::sync::Arc;

use std::collections::BTreeMap;
use tokio::sync::oneshot;
use tongs_core::engine::{CancellationToken, EngineId, ModelName, ServerError};
use tongs_core::entry::Ended;
use tongs_core::events::{Event, RunStart, TurnEnd};
use tongs_core::ids::SessionId;
use tongs_core::outcome::{Reused, Usage, Verdict};

use tongs_core::entry::HeadName;
use tongs_core::ids::EntryId;
use tongs_core::run::{Price, RunError, SessionError, Stop};
use tongs_core::tools::{Decision, Recorded};
use tongs_core::units::Tokens as CoreTokens;
use tongs_core::wire::ReasoningRule;
use tongs_tui::{
    Config, Depth, Engine, Held, Key, KeyCode, Keys, LeftOut, Mods, Mono, Motion, Msg, NodeId,
    Price as TreePrice, SessionCard, SessionId as CardId, Stop as UiStop, Theme, Tokens, TreeNode,
    TreeSnapshot, UiEvent,
};

use super::{Action, Controller, FRAME_MS, Finish, Header, Opening, Wake};
use crate::chat::Began;
use crate::chat::approver::Ask;
use crate::chat::keys::Turn;
use crate::chat::listing::Listing;
use crate::chat::map::Now;
use crate::chat::restore::Replay;
use crate::chat::tests::fixtures::{asked, planned, reported, run_end, turn_ended};
use crate::chat::tests::screen::Screen;
use crate::chat::tree::{Choice, Moved, Refreshed, Shown, Target};
use crate::exit::Exit;
use crate::mcp::SessionTools;
use crate::sessions::Admitted;

const COLS: u16 = 80;
const ROWS: u16 = 24;

struct Rig {
    chat: Controller,
    screen: Screen,
    now: u64,
    shells: Vec<(String, CancellationToken)>,
    connects: Vec<(String, CancellationToken)>,
}

impl Rig {
    fn new() -> Self {
        Self::with_motion(Motion::Reduced)
    }

    fn with_motion(motion: Motion) -> Self {
        let mut chat = Controller::new(Config {
            cols: COLS,
            rows: ROWS,
            theme: Theme::Dark,
            depth: Depth::Ansi16,
            motion,
            keys: Keys::Disambiguated,
        });
        chat.clock(Mono(1));
        Self {
            chat,
            screen: Screen::new(COLS, ROWS),
            now: 1,
            shells: Vec::new(),
            connects: Vec::new(),
        }
    }

    fn metered() -> Self {
        let mut rig = Self::new();
        rig.ask_meter();
        rig
    }

    fn ask_meter(&mut self) {
        let show = tongs_tui::Show::default()
            .set(tongs_tui::ShowKey::Meter, "true")
            .unwrap();
        self.chat.shown(show, Vec::new());
    }

    fn at(&self) -> Now {
        Now {
            mono: Mono(self.now),
            unix: 1_000_000 + self.now,
        }
    }

    fn draw(&mut self) -> String {
        self.draw_unread();
        self.screen.text()
    }

    fn draw_unread(&mut self) {
        self.now += FRAME_MS + 1;
        self.chat.clock(Mono(self.now));
        if let Some(bytes) = self.chat.frame(Mono(self.now)) {
            self.screen.feed(&bytes);
        }
    }

    fn key(&mut self, key: Key) {
        self.read(Msg::Key(key), self.now);
    }

    fn signal(&mut self, exit: Exit) {
        let now = self.at();
        self.chat.wake(Wake::Signal(exit), now);
    }

    fn read(&mut self, message: Msg, at: u64) {
        let now = self.at();
        self.chat.wake(
            Wake::Input {
                message,
                at: Mono(at),
            },
            now,
        );
    }

    fn run_until_quiet(&mut self) -> String {
        for _ in 0..1_000 {
            self.chat.clock(Mono(self.now));
            if let Some(bytes) = self.chat.frame(Mono(self.now)) {
                self.screen.feed(&bytes);
            }
            let Some(ms) = self.chat.wait(Mono(self.now)) else {
                assert!(
                    self.chat.ui.render().is_empty(),
                    "the loop went to sleep on input with the terminal one frame behind the UI"
                );
                return self.screen.text();
            };
            self.now += ms.max(1);
        }
        panic!("the clock never goes quiet");
    }

    fn tick(&mut self, ms: u64) {
        self.now += ms;
        self.chat.clock(Mono(self.now));
    }

    fn typed(&mut self, text: &str) {
        self.read(Msg::Paste { text: text.into() }, self.now);
    }

    fn keyed(&mut self, text: &str) {
        for c in text.chars() {
            self.key(Key::char(c));
        }
    }

    fn core(&mut self, event: &Event) {
        let now = self.at();
        self.chat.wake(Wake::Core(event.clone()), now);
    }

    fn asked_of_runtime(&mut self) -> Vec<Action> {
        let mut asked = Vec::new();
        loop {
            let mut refreshes = 0;
            for action in self.chat.actions() {
                if matches!(action, Action::Refresh { .. }) {
                    refreshes += 1;
                } else {
                    asked.push(action);
                }
            }
            if refreshes == 0 {
                return asked;
            }
            for _ in 0..refreshes {
                self.chat.refreshed(Ok(Refreshed::default()));
            }
        }
    }

    fn prompts(&mut self) -> Vec<(String, CancellationToken)> {
        let mut prompts = Vec::new();
        for action in self.asked_of_runtime() {
            match action {
                Action::Prompt { text, cancel } => prompts.push((text, cancel)),
                Action::Shell { command, cancel } => self.shells.push((command, cancel)),
                Action::Connect { engine, cancel } => self.connects.push((engine, cancel)),
                Action::Resume { .. }
                | Action::Compact { .. }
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
                | Action::Bytes(_) => {}
            }
        }
        prompts
    }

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

    fn end(&mut self, stop: Stop) {
        self.core(&Event::RunEnded { stop, turns: 1 });
        self.chat.run_done(Finish::Returned(Ok(run_end(stop))));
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
    let mut rig = Rig::metered();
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
    assert!(!(rig.chat.facts().turn != Turn::Idle), "the run is over");
}

#[test]
fn esc_cancels_the_running_turn_by_its_token_and_the_partial_answer_stays_marked() {
    let mut rig = Rig::new();
    let cancel = rig.send("tell me a story");
    rig.core(&delta("Once upon"));
    rig.key(Key::plain(KeyCode::Esc));
    assert!(cancel.is_cancelled(), "Esc fires the run's token");
    assert!(
        (rig.chat.facts().turn != Turn::Idle),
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
        !text.contains("refused"),
        "a cancel is not a refusal:\n{text}"
    );
    assert!(rig.chat.facts().turn == Turn::Idle, "the turn is over");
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
    rig.chat
        .run_done(Finish::Returned(Err(RunError::ApprovalTransport {
            detail: "gone".into(),
        })));
    assert!(rig.prompts().is_empty(), "a failure sends nothing");
    let text = rig.draw();
    assert!(
        text.contains("the engine went away — start it again (connect)"),
        "the failure is named:\n{text}"
    );
    assert!(
        text.lines().rev().any(|line| line.contains("second")),
        "the text waits in the composer:\n{text}"
    );
}

const ARMING_MS: u64 = 400;

fn ask(rig: &mut Rig) -> oneshot::Receiver<Decision> {
    rig.core(&planned("c1", "ls"));
    rig.core(&asked("c1", "ls"));
    let (reply, answer) = oneshot::channel();
    rig.chat.ask(Ask { reply });
    answer
}

#[test]
fn an_approval_waits_for_its_arming_then_is_answered_once_always_or_rejected() {
    let reject = || Decision::RejectOnce {
        why: super::REJECTED.into(),
    };
    for (key, expected) in [
        (Key::char('y'), Decision::AllowOnce),
        (Key::plain(KeyCode::Enter), Decision::AllowOnce),
        (Key::char('a'), Decision::AllowAlways),
        (Key::char('n'), reject()),
        (Key::plain(KeyCode::Esc), reject()),
    ] {
        let mut rig = Rig::new();
        let cancel = rig.send("list the files");
        let mut answer = ask(&mut rig);
        let text = rig.draw();
        assert!(text.contains("ls"), "the prompt shows the command:\n{text}");
        rig.key(Key::char('y'));
        assert!(
            answer.try_recv().is_err(),
            "a key that allows, before the card is armed, does nothing"
        );
        rig.tick(ARMING_MS);
        for idle in [Key::char('x'), Key::char('r')] {
            rig.key(idle);
            assert!(answer.try_recv().is_err(), "{idle:?} does not answer");
        }
        rig.key(key);
        assert_eq!(answer.try_recv().ok(), Some(expected.clone()), "{key:?}");
        assert!(!cancel.is_cancelled(), "{key:?} does not cancel the turn");
    }
}

#[test]
fn a_decision_made_before_the_approvers_question_arrives_is_kept_for_it() {
    let mut rig = Rig::new();
    rig.send("list");
    rig.core(&planned("c1", "ls"));
    rig.core(&asked("c1", "ls"));
    rig.tick(ARMING_MS);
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
        "ctrl+d with text in the composer does not quit"
    );
    rig.key(Key::ctrl('c'));
    rig.key(Key::ctrl('d'));
    assert_eq!(rig.chat.ending(), Some(Exit::Ok), "on an empty one it does");

    let mut rig = Rig::new();
    let cancel = rig.send("go");
    rig.signal(Exit::Terminated);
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
    rig.chat.run_done(Finish::Returned(Err(RunError::Busy {
        session: "0123456789abcdef0123456789abcdef"
            .parse::<SessionId>()
            .unwrap(),
    })));
    let text = rig.draw();
    assert!(
        text.contains("a run is on in this chat") && text.contains("(busy)"),
        "named:\n{text}"
    );
    assert!(
        rig.chat.facts().turn == Turn::Idle,
        "the chat takes a new message"
    );
    rig.typed("again");
    rig.key(Key::plain(KeyCode::Enter));
    assert_eq!(rig.prompts().len(), 1, "and sends it");
}

#[test]
fn an_unreadable_call_is_a_row_and_the_run_it_does_not_end_stays_on_and_stoppable() {
    for stop_first in [false, true] {
        let mut rig = Rig::new();
        let cancel = rig.send("go");
        rig.core(&turn_ended(
            reported(100, 90),
            Verdict::NotReported,
            TurnEnd::Refused {
                error: ServerError {
                    kind: Some("tool_call_parse".into()),
                    code: None,
                    message: "bad".into(),
                },
            },
        ));
        let text = rig.draw();
        assert!(text.contains("unreadable_call"), "named:\n{text}");
        if stop_first {
            rig.key(Key::plain(KeyCode::Esc));
            assert!(
                cancel.is_cancelled(),
                "Esc stops the run the row did not end"
            );
            rig.core(&cancelled_turn());
            rig.end(Stop::Cancelled);
        } else {
            rig.typed("later");
            rig.key(Key::plain(KeyCode::Enter));
            assert!(rig.prompts().is_empty(), "Enter queues behind the run");
            rig.core(&delta("Second try."));
            rig.core(&turn_ended(
                reported(120, 110),
                Verdict::NotReported,
                answered(),
            ));
            rig.end(Stop::EndTurn);
            assert_eq!(
                rig.prompts()
                    .iter()
                    .map(|(text, _)| text.as_str())
                    .collect::<Vec<_>>(),
                ["later"],
                "the queued message goes once, when the run ends"
            );
        }
        let text = rig.draw();
        assert_eq!(
            text.matches("◌ stopped").count(),
            usize::from(stop_first),
            "one end for the run:\n{text}"
        );
        assert!(
            stop_first || text.find("unreadable_call") < text.find("Second try."),
            "the answer after the row is drawn after it:\n{text}"
        );
    }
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

#[test]
fn a_run_of_two_requests_draws_one_meter_and_sends_the_queued_message_once() {
    let mut rig = Rig::metered();
    rig.send("first");
    rig.typed("second");
    rig.key(Key::plain(KeyCode::Enter));
    let met = || Verdict::Met {
        floor: CoreTokens::new(80),
        cached: CoreTokens::new(90),
    };
    rig.core(&turn_ended(
        reported(100, 90),
        met(),
        TurnEnd::Answered {
            finish: Some("tool_calls".into()),
        },
    ));
    rig.core(&delta("done"));
    rig.core(&turn_ended(reported(130, 120), met(), answered()));
    assert!(
        rig.prompts().is_empty(),
        "nothing starts while the run is on"
    );
    rig.end(Stop::EndTurn);
    let prompts = rig.prompts();
    assert_eq!(
        prompts
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>(),
        ["second"],
        "the queued message goes once, when the run ends"
    );
    let text = rig.draw();
    assert_eq!(
        text.matches("request 2 of 2").count(),
        1,
        "one meter for the run, after its answer:\n{text}"
    );
    assert!(
        text.find("done") < text.find("request 2 of 2"),
        "the meter follows the answer:\n{text}"
    );
}

#[test]
fn esc_on_a_queued_message_that_waits_for_the_run_to_return_drops_it_unsent() {
    let mut rig = Rig::new();
    rig.send("first");
    rig.typed("second");
    rig.key(Key::plain(KeyCode::Enter));
    rig.core(&Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    });
    rig.key(Key::plain(KeyCode::Esc));
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
    assert!(
        rig.prompts().is_empty(),
        "the stopped message is never sent"
    );
    assert!(rig.chat.facts().turn == Turn::Idle, "and no run is on");
}

#[test]
fn a_lost_message_is_told_and_the_next_one_that_waits_for_the_run_still_runs() {
    let mut rig = Rig::new();
    rig.typed("first");
    rig.key(Key::plain(KeyCode::Enter));
    assert_eq!(rig.prompts().remove(0).0, "first");
    rig.core(&Event::RunEnded {
        stop: Stop::Cancelled,
        turns: 0,
    });
    rig.typed("second");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat
        .run_done(Finish::Returned(Ok(tongs_core::run::RunEnd {
            lost: Some(tongs_core::journal::Lost::Message),
            ..run_end(Stop::Cancelled)
        })));
    let text = rig.draw();
    assert!(text.contains("(not_sent)"), "{text}");
    assert_eq!(rig.prompts().remove(0).0, "second");
    assert!(
        rig.chat.facts().turn != Turn::Idle,
        "the screen shows a run:\n{text}"
    );
}

fn entry(n: u8) -> EntryId {
    EntryId::from_bytes([n; 16])
}

fn head(name: &str) -> HeadName {
    HeadName::new(name).unwrap()
}

fn node(id: u64, parent: Option<u64>, label: &str, turn: u32) -> TreeNode {
    TreeNode {
        id: NodeId(id),
        parent: parent.map(NodeId),
        label: label.into(),
        turn,
        tokens: Some(Tokens(100 * id)),
        price: TreePrice {
            reread: Some(Tokens(40)),
            kept: None,
            seconds: None,
        },
        prompt: (turn > 0).then(|| label.to_owned()),
    }
}

fn two_turns(first: &Target) -> Shown {
    let at = |active| Shown {
        snapshot: TreeSnapshot {
            nodes: vec![
                node(0, None, "start", 0),
                node(1, Some(0), "one", 1),
                node(2, Some(1), "two", 2),
            ],
            active: NodeId(active),
        },
        choices: BTreeMap::from([
            (
                NodeId(0),
                Choice {
                    target: Target::Branch(entry(8)),
                    edit: None,
                    retry: None,
                },
            ),
            (
                NodeId(1),
                Choice {
                    target: first.clone(),
                    edit: Some(entry(8)),
                    retry: Some((entry(9), 0)),
                },
            ),
            (
                NodeId(2),
                Choice {
                    target: Target::Switch(head("main")),
                    edit: Some(entry(10)),
                    retry: Some((entry(11), 1)),
                },
            ),
        ]),
        unused: Some(head("b1")),
    };
    at(2)
}

fn at_one(first: &Target) -> Shown {
    let mut shown = two_turns(first);
    shown.snapshot.active = NodeId(1);
    shown
}

fn no_floor() -> Price {
    Price::NoFloor {
        prompt: CoreTokens::new(40),
        time: None,
    }
}

fn session(n: u8) -> SessionId {
    let mut bytes = [0; 16];
    bytes[15] = n;
    SessionId::from_bytes(bytes)
}

fn opening(began: Began) -> Opening {
    Opening {
        session: session(1),
        header: Header {
            model: "m".into(),
            engine: "fake".into(),
            folder: "~/w".into(),
        },
        began,
        home: None,
        replay: Replay::default(),
        info: Vec::new(),
        notes: Vec::new(),
        start_mode: None,
    }
}

impl Rig {
    fn with_tree(shown: Shown) -> Self {
        Self::with_tree_in(Motion::Reduced, shown)
    }

    fn with_tree_in(motion: Motion, shown: Shown) -> Self {
        let mut rig = Self::with_motion(motion);
        rig.chat.open(opening(Began::New));
        let actions = rig.chat.actions();
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Refresh {
                    moved: None,
                    card: false,
                    held: true,
                    ..
                }]
            ),
            "the chat reads the tree first: {actions:?}"
        );
        rig.chat.refreshed(Ok(Refreshed {
            shown,
            tip: Some(entry(20)),
            ..Refreshed::default()
        }));
        rig
    }

    fn choose(&mut self, up: usize, key: Key) {
        self.key(Key::ctrl('t'));
        for _ in 0..up {
            self.key(Key::plain(KeyCode::Up));
        }
        self.key(key);
    }
}

#[test]
fn enter_on_a_turn_goes_there_and_the_ui_says_so_once_the_tree_after_it_is_read() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { at, name, .. }] if *at == entry(12) && *name == head("b1")),
        "a new head at the turn's end: {actions:?}"
    );
    rig.typed("held");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(
        rig.prompts().is_empty(),
        "a message sent while the move is out waits for it"
    );
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(12),
        entry: entry(13),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh {
                moved: Some(Moved::Branched { from: Some(tip), .. }),
                card: false,
                held: true,
                ..
            }] if *tip == entry(20)
        ),
        "the tree after the move is read, with the path on screen it left: {actions:?}"
    );
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Branch(entry(12))),
        ..Refreshed::default()
    }));
    let prompts = rig.prompts();
    assert_eq!(
        prompts.first().map(|(text, _)| text.as_str()),
        Some("held"),
        "the held message goes once the move is drawn"
    );
    let text = rig.draw();
    assert!(
        text.contains("switched to turn 1 · one"),
        "the UI's switch line:\n{text}"
    );
    assert!(!text.contains("branch from"), "no fork rule:\n{text}");
}

#[test]
fn e_on_a_turn_sends_the_edited_message_on_a_branch_with_one_rule() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::char('e'));
    rig.typed(" again");
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(8)),
        "a new head where the turn's message began: {actions:?}"
    );
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(8),
        entry: entry(14),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Prompt { text, .. }] if text == "one again"),
        "the edited text is sent at once, with no read of the tree first: {actions:?}"
    );
    let text = rig.draw();
    assert!(
        crumb(&text, "start › one again"),
        "the breadcrumb is on the new branch while its run is on:\n{text}"
    );
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    rig.core(&delta("Edited answer."));
    rig.end(Stop::EndTurn);
    let mut tree = two_turns(&Target::Branch(entry(12)));
    tree.snapshot.nodes.push(node(3, Some(0), "one again", 1));
    tree.snapshot.active = NodeId(3);
    rig.chat.refreshed(Ok(Refreshed {
        shown: tree,
        ..Refreshed::default()
    }));
    let text = rig.draw();
    assert_eq!(
        text.matches("branch from turn 0").count(),
        1,
        "one rule, the UI's:\n{text}"
    );
    assert!(
        !text.contains("switched to"),
        "a branch to a new turn is no switch:\n{text}"
    );
    assert!(
        text.find("branch from turn 0") < text.find("one again")
            && text.find("one again") < text.find("Edited answer."),
        "the rule, the edited message, its answer:\n{text}"
    );
}

fn crumb(text: &str, crumb: &str) -> bool {
    text.lines()
        .any(|line| line.trim_end_matches(['─', ' ']).ends_with(crumb) && line.contains('─'))
}

#[test]
fn an_edit_whose_branch_is_refused_takes_its_breadcrumb_away() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    let text = rig.draw();
    assert!(
        !text.contains(" › "),
        "one line of turns has no path to say:\n{text}"
    );
    rig.choose(1, Key::char('e'));
    rig.typed(" again");
    rig.key(Key::plain(KeyCode::Enter));
    let text = rig.draw();
    assert!(
        crumb(&text, "start › one again"),
        "ahead to the branch the edit asked for:\n{text}"
    );
    rig.chat.move_done(Err(SessionError::HeadExists {
        head: head("b1"),
        at: entry(8),
    }));
    let text = rig.draw();
    assert!(
        !text.contains(" › "),
        "refused: back where the conversation is:\n{text}"
    );
}

#[test]
fn r_on_a_turn_branches_where_its_request_ended_and_sends_it_again_at_once() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::char('r'));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(9)),
        "a new head at the retry point: {actions:?}"
    );
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(9),
        entry: entry(15),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Resume { .. }]),
        "the request is sent again, with no read of the tree first: {actions:?}"
    );
    assert!(rig.chat.facts().turn != Turn::Idle, "a run is on");
    let text = rig.draw();
    assert!(
        text.contains("branch from turn 0"),
        "the rule names the turn the new answer follows, as an edit's does:\n{text}"
    );
    assert!(
        text.contains("Esc stop") || text.contains("esc stop"),
        "and the UI shows the turn running:\n{text}"
    );
}

#[test]
fn the_open_tree_takes_esc_before_the_cancel_and_moves_nothing_while_a_run_is_on() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    let cancel = rig.send("hi");
    rig.key(Key::ctrl('t'));
    rig.key(Key::plain(KeyCode::Esc));
    assert!(!cancel.is_cancelled(), "Esc closes the tree first");
    rig.choose(1, Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        rang(&actions),
        "a move while a run is on rings the bell: {actions:?}"
    );
    rig.choose(1, Key::char('r'));
    let actions = rig.chat.actions();
    assert!(rang(&actions), "and so does a retry: {actions:?}");
    rig.key(Key::plain(KeyCode::Esc));
    assert!(cancel.is_cancelled(), "with the tree closed, Esc cancels");
}

#[test]
fn a_refused_move_is_a_named_row_and_moves_nothing() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(2, Key::plain(KeyCode::Enter));
    assert_eq!(rig.chat.actions().len(), 1, "the branch");
    rig.chat.move_done(Err(SessionError::HeadExists {
        head: head("b1"),
        at: entry(8),
    }));
    assert!(rig.chat.actions().is_empty(), "no refresh");
    let text = rig.draw();
    assert!(text.contains("head_exists"), "named:\n{text}");
}

#[test]
fn a_switch_draws_the_uis_switch_line_then_the_path_it_went_to_and_keeps_the_composer() {
    for draft in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        if draft {
            rig.typed("half a thought");
        }
        rig.choose(1, Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("b1")),
            "a switch to the head that names the node: {actions:?}"
        );
        rig.core(&Event::HeadSwitched {
            from: head("main"),
            head: head("b1"),
            to: entry(13),
            entry: entry(14),
            price: no_floor(),
        });
        rig.chat.move_done(Ok(()));
        assert_eq!(rig.chat.actions().len(), 1, "the refresh");
        rig.chat.refreshed(Ok(Refreshed {
            shown: at_one(&Target::Switch(head("b1"))),
            replay: Some(Replay {
                todo: tongs_tui::TodoList::default(),
                budget: None,
                messages: vec![
                    Msg::Event(UiEvent::UserMessage {
                        text: "other two".into(),
                    }),
                    Msg::Event(UiEvent::TurnStarted),
                    Msg::Event(UiEvent::TextDelta {
                        text: "Other second.".into(),
                    }),
                    Msg::Event(UiEvent::TurnEnded { stop: UiStop::Done }),
                ],
                end: Mono(5),
                tools: SessionTools::Made,
                mode: Recorded::Never,
            }),
            ..Refreshed::default()
        }));
        assert!(
            rig.prompts().is_empty(),
            "a replayed message is not sent again"
        );
        let text = rig.draw();
        assert!(
            text.contains("switched to turn 1 · one"),
            "the UI's switch line:\n{text}"
        );
        assert!(!text.contains("branch from"), "no fork rule:\n{text}");
        assert!(
            text.contains("other two") && text.contains("Other second."),
            "b1's turn past the parting:\n{text}"
        );
        assert!(
            text.find("switched to turn 1") < text.find("other two"),
            "the line comes before the turns past it:\n{text}"
        );
        if draft {
            assert!(
                text.lines()
                    .rev()
                    .any(|line| line.contains("half a thought")),
                "the text the person was typing stays:\n{text}"
            );
        }
    }
}

#[test]
fn a_reopened_session_shows_its_card_title_and_context_known_or_not() {
    for known in [true, false] {
        let mut rig = Rig::new();
        rig.screen = Screen::new(120, ROWS);
        rig.read(
            Msg::Resize {
                cols: 120,
                rows: ROWS,
            },
            rig.now,
        );
        rig.chat.open(opening(Began::Reopened(Held::Empty)));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Refresh { card: true, .. }]),
            "{actions:?}"
        );
        let (warm, will_reread) = if known {
            (Some(Tokens(0)), Some(Tokens(1_400)))
        } else {
            (None, None)
        };
        rig.chat.refreshed(Ok(Refreshed {
            card: Some(UiEvent::Resumed {
                turns: 2,
                warm,
                will_reread,
                seconds: None,
            }),
            title: "fix the parser".into(),
            used: Some(Tokens(2_300)),
            ..Refreshed::default()
        }));
        rig.now += FRAME_MS + 1;
        rig.chat.clock(Mono(rig.now));
        let bytes = rig.chat.frame(Mono(rig.now)).unwrap_or_default();
        rig.screen.feed(&bytes);
        let text = rig.screen.text();
        assert!(text.contains("resumed · 2 turns"), "the card:\n{text}");
        if known {
            assert!(text.contains("1.4k"), "what it will re-read:\n{text}");
        } else {
            // RE-PIN(2026-12-16): an unknown state was said as `engine state unknown` under the card on every resume
            // of an engine with no reuse rule. FAIL-first: red against that row.
            assert!(
                !text.contains("engine state unknown") && !text.contains("cached"),
                "an unknown state is not said and no number or verdict is made up:\n{text}"
            );
        }
        // RE-PIN(2026-12-16): the title was drawn again on the hint row beside the meter; it is the tab's, and the screen
        // says it once, nowhere. FAIL-first: red against the hint row that carried it.
        assert!(
            String::from_utf8_lossy(&bytes).contains("\x1b]2;tongs · fix the parser\x1b\\"),
            "the title names the tab: {:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(
            !text.contains("fix the parser"),
            "the screen does not say it a second time:\n{text}"
        );
        assert!(text.contains("2.3k"), "the context in use:\n{text}");
    }
}

fn move_rows(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| line.starts_with("↪ the "))
        .collect()
}

impl Rig {
    fn requests(&mut self, requests: &[Usage]) {
        for (n, usage) in requests.iter().enumerate() {
            let finish = if n + 1 == requests.len() {
                "stop"
            } else {
                "tool_calls"
            };
            self.core(&turn_ended(
                *usage,
                Verdict::NoFloor,
                TurnEnd::Answered {
                    finish: Some(finish.into()),
                },
            ));
        }
        self.core(&delta("done"));
        self.end(Stop::EndTurn);
    }
}

fn unreported() -> Usage {
    Usage {
        reused: Reused::NotReported,
        completion: None,
    }
}

#[test]
fn the_first_request_after_a_switch_is_drawn_beside_the_bound_its_line_quoted_never_the_last() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.ask_meter();
    rig.choose(1, Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("b1")),
        "{actions:?}"
    );
    rig.chat.move_done(Ok(()));
    rig.chat.actions();
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Switch(head("b1"))),
        ..Refreshed::default()
    }));
    let text = rig.draw();
    assert!(
        text.contains("switched to turn 1 · one · next turn reloads up to 40"),
        "the switch line's bound:\n{text}"
    );
    rig.send("next");
    rig.requests(&[reported(100, 73), reported(120, 110), reported(130, 111)]);
    let text = rig.draw();
    assert!(
        text.contains("request 3 of 3"),
        "the meter, the last request's:\n{text}"
    );
    assert_eq!(
        move_rows(&text),
        ["↪ the switch reloaded 27 · quoted up to 40"],
        "the first request's count, beside the line's bound:\n{text}"
    );
    rig.send("again");
    rig.requests(&[reported(140, 130)]);
    assert_eq!(
        move_rows(&rig.draw()).len(),
        1,
        "a move owes one row: the next run owes none"
    );
}

#[test]
fn enter_on_a_turn_mid_path_branches_there_and_its_row_names_the_branch_beside_the_line_s_bound() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(12),
        entry: entry(13),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    rig.chat.actions();
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Branch(entry(12))),
        ..Refreshed::default()
    }));
    let text = rig.draw();
    assert!(
        text.contains("switched to turn 1 · one · next turn reloads up to 40"),
        "{text}"
    );
    rig.send("next");
    rig.requests(&[reported(100, 73), reported(130, 111)]);
    let text = rig.draw();
    assert_eq!(
        move_rows(&text),
        ["↪ the branch reloaded 27 · quoted up to 40"],
        "a new head the message opens a run on, as a replay names it, beside the switch line's bound:\n{text}"
    );
}

#[test]
fn lost_events_leave_the_move_unpaid_rather_than_paid_by_a_later_request() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    rig.chat.move_done(Ok(()));
    rig.chat.actions();
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Switch(head("b1"))),
        ..Refreshed::default()
    }));
    rig.send("next");
    rig.core(&Event::Lagged { dropped: 4 });
    rig.requests(&[reported(130, 111)]);
    let text = rig.draw();
    assert!(
        move_rows(&text).is_empty(),
        "the first request's end may have been lost: no row:\n{text}"
    );
}

#[test]
fn a_switch_one_step_on_draws_no_line_so_its_row_quotes_no_bound() {
    let mut rig = Rig::with_tree(at_one(&Target::Branch(entry(12))));
    rig.key(Key::ctrl('t'));
    rig.key(Key::plain(KeyCode::Down));
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("main")),
        "the turn after the one the conversation is at, on main: {actions:?}"
    );
    rig.chat.move_done(Ok(()));
    rig.chat.actions();
    rig.chat.refreshed(Ok(Refreshed {
        shown: two_turns(&Target::Branch(entry(12))),
        ..Refreshed::default()
    }));
    assert!(
        !rig.draw().contains("switched to"),
        "a step forward is no switch line"
    );
    rig.send("next");
    rig.requests(&[reported(100, 73)]);
    let text = rig.draw();
    assert_eq!(
        move_rows(&text),
        ["↪ the switch reloaded 27"],
        "no line quoted a bound, so the row has none:\n{text}"
    );
}

#[test]
fn a_first_request_without_counts_pays_the_move_with_nothing_and_a_refused_move_owes_nothing() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    rig.chat.move_done(Ok(()));
    rig.chat.actions();
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Switch(head("b1"))),
        ..Refreshed::default()
    }));
    rig.send("next");
    rig.requests(&[unreported(), reported(120, 110)]);
    rig.send("again");
    rig.requests(&[reported(140, 120)]);
    let text = rig.draw();
    assert!(
        move_rows(&text).is_empty(),
        "no counts on the first request: no row, and no later request stands in for it:\n{text}"
    );

    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    rig.chat.move_done(Err(SessionError::UnknownHead {
        session: session(1),
        head: head("b1"),
    }));
    rig.send("next");
    rig.requests(&[reported(100, 73)]);
    let text = rig.draw();
    assert!(
        move_rows(&text).is_empty(),
        "a refused move moved nothing:\n{text}"
    );
}

#[test]
fn a_session_opened_from_the_list_owes_nothing_for_a_move_made_in_the_one_it_left() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    rig.chat.move_done(Ok(()));
    rig.chat.actions();
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Switch(head("b1"))),
        ..Refreshed::default()
    }));
    rig.list();
    let chosen = rig.pick(&[2], 0);
    rig.chat
        .opened(Ok((chosen, Replay::default(), Held::Empty)));
    rig.chat.actions();
    rig.chat.refreshed(Err(SessionError::UnknownHead {
        session: chosen,
        head: head("main"),
    }));
    rig.send("next");
    rig.requests(&[reported(100, 73)]);
    let text = rig.draw();
    assert!(
        move_rows(&text).is_empty(),
        "the switch was the other session's:\n{text}"
    );
}

#[test]
fn an_edit_and_a_retry_draw_their_first_request_alone_and_a_reopen_beside_its_card() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::char('e'));
    rig.typed(" again");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.prompts().len(), 1, "the edited text is sent");
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    rig.requests(&[reported(90, 60), reported(95, 90)]);
    let text = rig.draw();
    assert_eq!(
        move_rows(&text),
        ["↪ the branch reloaded 30"],
        "a fork rule quotes no bound, so the row has none:\n{text}"
    );

    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::char('r'));
    rig.chat.move_done(Ok(()));
    rig.core(&Event::RunStarted {
        how: RunStart::Resume,
        engine: engine(),
    });
    rig.requests(&[reported(80, 72)]);
    assert_eq!(move_rows(&rig.draw()), ["↪ the retry reloaded 8"]);

    for (warm, quoted) in [
        (
            Some(Tokens(0)),
            "↪ the resume reloaded 12 · quoted up to 1.4k",
        ),
        (None, "↪ the resume reloaded 12"),
    ] {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::Reopened(Held::Empty)));
        rig.chat.actions();
        rig.chat.refreshed(Ok(Refreshed {
            card: Some(UiEvent::Resumed {
                turns: 2,
                warm,
                will_reread: Some(Tokens(1_400)),
                seconds: None,
            }),
            ..Refreshed::default()
        }));
        rig.send("next");
        rig.requests(&[reported(100, 88)]);
        let text = rig.draw();
        assert_eq!(
            move_rows(&text),
            [quoted],
            "the card's bound, or none where it said the engine state is unknown:\n{text}"
        );
    }
}

#[test]
fn a_refresh_asked_while_one_is_out_is_asked_once_when_it_comes_back() {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    assert_eq!(rig.chat.actions().len(), 1, "the first read of the tree");
    rig.typed("hi");
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Prompt { .. }]),
        "{actions:?}"
    );
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    rig.end(Stop::EndTurn);
    assert!(
        matches!(rig.chat.actions().as_slice(), [Action::ReadBranch]),
        "the run's end waits for the read that is out"
    );
    rig.chat.refreshed(Ok(Refreshed::default()));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Refresh { .. }]),
        "the tree after the run is read once: {actions:?}"
    );
    rig.chat.refreshed(Ok(Refreshed::default()));
    assert!(rig.chat.actions().is_empty(), "and only once");
}

fn listing_of(numbers: &[u8]) -> Listing {
    Listing {
        cards: numbers
            .iter()
            .enumerate()
            .map(|(place, n)| SessionCard {
                id: CardId(u64::try_from(place).unwrap()),
                title: format!("session number {n}"),
                folder: String::new(),
                model: "m".into(),
                age_secs: 60,
                turns: 1,
                tokens: Some(Tokens(10)),
                price: TreePrice::default(),
            })
            .collect(),
        ids: numbers
            .iter()
            .map(|&n| Admitted::anyway(session(n), &tongs_core::workfolder::WorkFolder::none()))
            .collect(),
        unreadable: 0,
        left_out: LeftOut::default(),
    }
}

const BELL: &[u8] = b"\x07";

fn rang(actions: &[Action]) -> bool {
    matches!(actions, [Action::Bytes(bytes)] if bytes.bytes() == BELL)
}

impl Rig {
    fn list(&mut self) -> (SessionId, Option<SessionId>) {
        self.key(Key::ctrl('o'));
        let actions = self.chat.actions();
        match actions.as_slice() {
            [Action::List { current, sent }] => (*current, *sent),
            other => panic!("ctrl+o reads the list: {other:?}"),
        }
    }

    fn pick_priced(&mut self, reread: Option<u64>) -> SessionId {
        let mut listing = listing_of(&[2]);
        for card in &mut listing.cards {
            card.price = TreePrice {
                reread: reread.map(Tokens),
                kept: None,
                seconds: None,
            };
        }
        self.chat.listed(Ok(listing));
        self.key(Key::plain(KeyCode::Enter));
        let actions = self.chat.actions();
        match actions.as_slice() {
            [Action::Open { session, .. }] => session.session(),
            other => panic!("Enter opens the card's session: {other:?}"),
        }
    }

    fn pick(&mut self, numbers: &[u8], place: usize) -> SessionId {
        self.chat.listed(Ok(listing_of(numbers)));
        for _ in 0..place {
            self.key(Key::plain(KeyCode::Down));
        }
        self.key(Key::plain(KeyCode::Enter));
        let actions = self.chat.actions();
        match actions.as_slice() {
            [Action::Open { session, .. }] => session.session(),
            other => panic!("Enter opens the card's session: {other:?}"),
        }
    }
}

#[test]
fn ctrl_o_lists_the_other_sessions_and_enter_opens_one_in_this_one_s_place() {
    let mut rig = Rig::with_tree(Shown::default());
    assert_eq!(
        rig.list(),
        (session(1), None),
        "the open session is left out, and nothing was sent"
    );
    rig.key(Key::ctrl('o'));
    assert!(
        rig.chat.actions().is_empty(),
        "a second ctrl+o while the read is out asks nothing more: the read out serves, and no bell"
    );
    rig.chat.listed(Ok(listing_of(&[3, 2])));
    let text = rig.draw();
    assert!(
        text.contains("session number 3") && text.contains("session number 2"),
        "the list is open on the cards:\n{text}"
    );
    rig.key(Key::plain(KeyCode::Down));
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Open { session: chosen, .. }] if chosen.session() == session(2)),
        "Enter opens the selected card's session: {actions:?}"
    );
    rig.typed("hi");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(
        rig.chat.actions().is_empty(),
        "nothing starts while the session opens"
    );
    let transcript = Replay {
        todo: tongs_tui::TodoList::default(),
        budget: None,
        messages: vec![
            Msg::Event(UiEvent::UserMessage {
                text: "an earlier question".into(),
            }),
            Msg::Event(UiEvent::TextDelta {
                text: "An earlier answer.".into(),
            }),
            Msg::Event(UiEvent::TurnEnded { stop: UiStop::Done }),
        ],
        end: Mono(5),
        tools: SessionTools::Made,
        mode: Recorded::Never,
    };
    rig.chat.opened(Ok((session(2), transcript, Held::Empty)));
    let text = rig.draw();
    let at = |what: &str| {
        text.find(what)
            .unwrap_or_else(|| panic!("{what:?} on screen:\n{text}"))
    };
    assert!(
        at("an earlier question") < at("An earlier answer.")
            && at("An earlier answer.") < at("› hi"),
        "the opened session's transcript, then the message sent while it opened:\n{text}"
    );
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [
                Action::Refresh {
                    moved: None,
                    card: true,
                    held: true,
                    ..
                },
                Action::Prompt { text, .. }
            ] if text == "hi"
        ),
        "its tree with the resume card, then the message: {actions:?}"
    );
    rig.chat.refreshed(Ok(Refreshed::default()));
    rig.end(Stop::EndTurn);
    drop(rig.prompts());
    assert_eq!(
        rig.list(),
        (session(2), Some(session(2))),
        "the session opened is the open one now, and its request was sent last"
    );
}

#[test]
fn a_list_a_key_came_after_is_not_shown_and_a_refused_opening_keeps_this_session() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.list();
    drop(rig.send("x"));
    rig.chat.listed(Ok(listing_of(&[2])));
    assert!(
        rig.chat.actions().is_empty(),
        "keys typed after ctrl+o were the composer's: the list is withdrawn, with no bell"
    );
    assert!(
        !rig.draw().contains("session number 2"),
        "and no list is drawn"
    );
    rig.end(Stop::EndTurn);
    drop(rig.prompts());
    assert_eq!(rig.list(), (session(1), Some(session(1))));
    assert_eq!(rig.pick(&[2], 0), session(2));
    rig.chat.opened(Err(SessionError::Locked {
        session: session(2),
        holder: None,
    }));
    let drawn = rig.draw();
    assert!(
        drawn.contains("is open in another client") && drawn.contains("(locked)"),
        "the refusal is a row:\n{drawn}"
    );
    assert!(rig.chat.actions().is_empty(), "nothing else is asked");
    assert_eq!(
        rig.list(),
        (session(1), Some(session(1))),
        "this session is still the open one"
    );
}

#[test]
fn a_journal_the_list_could_not_read_is_counted_on_a_row_of_its_own() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.list();
    rig.chat.listed(Ok(Listing {
        unreadable: 2,
        ..listing_of(&[2])
    }));
    let text = rig.draw();
    assert!(
        text.contains("session number 2"),
        "the list opens on what could be read:\n{text}"
    );
    rig.key(Key::plain(KeyCode::Esc));
    let text = rig.draw();
    assert!(
        text.contains("2 saved sessions could not be read")
            && text.contains("(unreadable_sessions)")
            && !text.contains("unreadable_sessions:"),
        "and the transcript under it counts what could not, words first and the name last (RE-PIN 2026-12-16):\n{text}"
    );
}

#[test]
fn once_another_session_s_request_was_sent_the_opened_one_s_floors_are_gone() {
    let mut rig = Rig::with_tree(Shown::default());
    drop(rig.send("x"));
    rig.end(Stop::EndTurn);
    drop(rig.prompts());
    rig.list();
    rig.pick(&[2], 0);
    rig.chat
        .opened(Ok((session(2), Replay::default(), Held::Empty)));
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh {
                card: true,
                held: false,
                ..
            }]
        ),
        "the engine holds session 1's request: its tree is priced without floors: {actions:?}"
    );
    rig.chat.refreshed(Ok(Refreshed {
        shown: two_turns(&Target::Branch(entry(12))),
        tip: Some(entry(20)),
        ..Refreshed::default()
    }));
    rig.choose(1, Key::plain(KeyCode::Enter));
    assert!(
        matches!(rig.chat.actions().as_slice(), [Action::Branch { .. }]),
        "Enter on turn one branches there"
    );
    let floor = Price::Floor {
        prompt: CoreTokens::new(40),
        floor: CoreTokens::new(30),
        reread: CoreTokens::new(10),
        time: None,
    };
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(12),
        entry: entry(13),
        price: floor,
    });
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh {
                moved: Some(Moved::Branched {
                    price: Price::NoFloor { prompt, time: None },
                    ..
                }),
                held: false,
                ..
            }] if *prompt == CoreTokens::new(40)
        ),
        "a branch's price loses its floor too: {actions:?}"
    );
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Branch(entry(12))),
        ..Refreshed::default()
    }));
    drop(rig.send("y"));
    rig.end(Stop::EndTurn);
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh { held: true, .. }, Action::ReadBranch]
        ),
        "its own request sent, the floors are back: {actions:?}"
    );
}

#[test]
fn ctrl_o_while_the_tree_is_read_lists_beside_the_read_whichever_lands_first() {
    for list_first in [false, true] {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        drop(rig.chat.actions());
        assert_eq!(
            rig.list(),
            (session(1), None),
            "the list's read starts beside the tree's: it reads only other sessions"
        );
        if !list_first {
            rig.chat.refreshed(Ok(Refreshed::default()));
        }
        rig.chat.listed(Ok(listing_of(&[2])));
        if list_first {
            rig.chat.refreshed(Ok(Refreshed::default()));
        }
        assert!(
            rig.chat.actions().is_empty(),
            "nothing more is asked, and no bell"
        );
        let text = rig.draw();
        assert!(
            text.contains("session number 2"),
            "the list is open (list first: {list_first}):\n{text}"
        );
    }
}

#[test]
fn an_edit_outlives_a_switch_whose_path_is_drawn_again_and_enter_still_sends_its_branch() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(0, Key::char('e'));
    rig.typed(" again");
    rig.choose(1, Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Switch { .. }]),
        "Enter on turn one switches to its path: {actions:?}"
    );
    rig.core(&Event::HeadSwitched {
        from: head("main"),
        head: head("b1"),
        to: entry(13),
        entry: entry(14),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.actions().len(), 1, "the refresh that draws it");
    rig.chat.refreshed(Ok(Refreshed {
        shown: at_one(&Target::Switch(head("b1"))),
        replay: Some(Replay {
            todo: tongs_tui::TodoList::default(),
            budget: None,
            messages: vec![
                Msg::Event(UiEvent::UserMessage {
                    text: "other two".into(),
                }),
                Msg::Event(UiEvent::TurnRestored),
                Msg::Event(UiEvent::TextDelta {
                    text: "Other second.".into(),
                }),
                Msg::Event(UiEvent::TurnEnded { stop: UiStop::Done }),
            ],
            end: Mono(5),
            tools: SessionTools::Made,
            mode: Recorded::Never,
        }),
        ..Refreshed::default()
    }));
    let text = rig.draw();
    assert!(
        text.contains("editing turn 2 · branch from turn 1"),
        "the turns drawn for the path started nothing, so the status rule still names the edit:\n{text}"
    );
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(10)),
        "Enter sends the edited message as a branch from before its turn, not a message on the new path: {actions:?}"
    );
}

#[test]
fn a_card_asked_after_esc_takes_no_key_and_the_run_s_token_has_fired() {
    let mut rig = Rig::new();
    let cancel = rig.send("list the files");
    rig.key(Key::plain(KeyCode::Esc));
    assert!(cancel.is_cancelled(), "Esc fires the run's token");
    let mut answer = ask(&mut rig);
    rig.tick(ARMING_MS);
    rig.key(Key::char('y'));
    assert!(
        answer.try_recv().is_err(),
        "no card was shown, so y answers nothing: the gate cancels the call on the token"
    );
}

#[test]
fn ctrl_c_on_an_armed_card_fires_the_run_s_token_and_the_card_takes_no_more_keys() {
    let mut rig = Rig::new();
    let cancel = rig.send("list the files");
    let mut answer = ask(&mut rig);
    rig.tick(ARMING_MS);
    rig.key(Key::ctrl('c'));
    assert!(
        cancel.is_cancelled(),
        "ctrl+c on the card fires the run's token"
    );
    rig.key(Key::char('y'));
    assert!(
        answer.try_recv().is_err(),
        "the card went with the stop, so y answers nothing: the gate cancels the call on the token"
    );
}

#[test]
fn an_edit_ends_when_another_session_opens_and_a_message_sent_meanwhile_goes_there_as_a_message() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(0, Key::char('e'));
    let text = rig.draw();
    assert!(
        text.contains("editing turn 2"),
        "editing this session's turn:\n{text}"
    );
    rig.list();
    let chosen = rig.pick(&[2], 0);
    rig.typed(" more");
    rig.key(Key::plain(KeyCode::Enter));
    let transcript = Replay {
        todo: tongs_tui::TodoList::default(),
        budget: None,
        messages: vec![
            Msg::Event(UiEvent::UserMessage {
                text: "an earlier question".into(),
            }),
            Msg::Event(UiEvent::TurnRestored),
            Msg::Event(UiEvent::TextDelta {
                text: "An earlier answer.".into(),
            }),
            Msg::Event(UiEvent::TurnEnded { stop: UiStop::Done }),
        ],
        end: Mono(5),
        tools: SessionTools::Made,
        mode: Recorded::Never,
    };
    rig.chat.opened(Ok((chosen, transcript, Held::Empty)));
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh { card: true, .. }, Action::Prompt { text, .. }] if text == "two more"
        ),
        "the edit was of the session left: the text goes to the one opened, as a message: {actions:?}"
    );
}

#[test]
fn a_stop_returns_the_queue_to_the_composer_whatever_end_the_core_gives_the_turn() {
    for stop in [Stop::EndTurn, Stop::Length] {
        let mut rig = Rig::new();
        let cancel = rig.send("first");
        rig.typed("second");
        rig.key(Key::plain(KeyCode::Enter));
        rig.key(Key::plain(KeyCode::Esc));
        assert!(cancel.is_cancelled(), "Esc fires the run's token");
        rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
        rig.end(stop);
        assert!(
            rig.prompts().is_empty(),
            "a stop sends nothing, however the run ended ({stop:?})"
        );
        assert!(rig.chat.facts().turn == Turn::Idle, "no run is on");
        let text = rig.draw();
        assert!(
            text.lines().rev().any(|line| line.contains("second")),
            "the text waits in the composer:\n{text}"
        );
        rig.key(Key::plain(KeyCode::Enter));
        assert_eq!(rig.prompts().len(), 1, "and Enter sends it");
    }
}

fn place(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} is on screen:\n{text}"))
}

#[test]
fn a_message_typed_while_a_switch_is_out_is_drawn_below_the_path_it_went_to_and_sent_once() {
    for during_read in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        rig.choose(1, Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Switch { .. }]),
            "the switch: {actions:?}"
        );
        if !during_read {
            rig.typed("held");
            rig.key(Key::plain(KeyCode::Enter));
            assert!(
                rig.chat.actions().is_empty(),
                "nothing starts while the switch is out"
            );
        }
        rig.core(&Event::HeadSwitched {
            from: head("main"),
            head: head("b1"),
            to: entry(13),
            entry: entry(14),
            price: no_floor(),
        });
        rig.chat.move_done(Ok(()));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Refresh { .. }]),
            "the read that draws the switch, and no prompt before it: {actions:?}"
        );
        if during_read {
            rig.typed("held");
            rig.key(Key::plain(KeyCode::Enter));
            assert!(
                rig.chat.actions().is_empty(),
                "nothing starts while the read that draws the switch is out"
            );
        }
        rig.chat.refreshed(Ok(Refreshed {
            shown: at_one(&Target::Switch(head("b1"))),
            replay: Some(Replay {
                todo: tongs_tui::TodoList::default(),
                budget: None,
                messages: vec![
                    Msg::Event(UiEvent::UserMessage {
                        text: "other two".into(),
                    }),
                    Msg::Event(UiEvent::TurnRestored),
                    Msg::Event(UiEvent::TextDelta {
                        text: "Other second.".into(),
                    }),
                    Msg::Event(UiEvent::TurnEnded { stop: UiStop::Done }),
                ],
                end: Mono(5),
                tools: SessionTools::Made,
                mode: Recorded::Never,
            }),
            ..Refreshed::default()
        }));
        let prompts = rig.prompts();
        assert_eq!(
            prompts
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>(),
            ["held"],
            "the message goes once the path is drawn"
        );
        rig.core(&Event::RunStarted {
            how: RunStart::Prompt,
            engine: engine(),
        });
        rig.core(&delta("Held answer."));
        rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
        rig.end(Stop::EndTurn);
        let text = rig.draw();
        let order = [
            place(&text, "switched to turn 1"),
            place(&text, "other two"),
            place(&text, "Other second."),
            place(&text, "held"),
            place(&text, "Held answer."),
        ];
        assert!(
            order.is_sorted(),
            "the switch line, the path it went to, then the message and its answer: {order:?}\n{text}"
        );
        assert!(rig.prompts().is_empty(), "sent once");
    }
}

#[test]
fn a_message_typed_while_a_retry_s_branch_is_made_waits_behind_the_retried_answer() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::char('r'));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { .. }]),
        "the retry's branch: {actions:?}"
    );
    rig.typed("later");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(
        rig.chat.actions().is_empty(),
        "nothing starts while the branch is made"
    );
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(9),
        entry: entry(15),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Resume { .. }]),
        "the retried request alone: {actions:?}"
    );
    rig.core(&Event::RunStarted {
        how: RunStart::Resume,
        engine: engine(),
    });
    rig.core(&delta("Retried answer."));
    rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
    let prompts = rig.prompts();
    assert_eq!(
        prompts
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>(),
        ["later"],
        "the message goes once the retry has answered"
    );
    let text = rig.draw();
    let order = [
        place(&text, "branch from turn 0"),
        place(&text, "Retried answer."),
        place(&text, "later"),
    ];
    assert!(
        order.is_sorted(),
        "the fork rule, the retried answer, then the message: {order:?}\n{text}"
    );
}

#[test]
fn a_run_dropped_at_the_end_of_its_grace_leaves_the_list_s_read_to_land() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.list();
    let cancel = rig.send("first");
    rig.key(Key::plain(KeyCode::Esc));
    assert!(cancel.is_cancelled(), "Esc fires the run's token");
    rig.chat.run_done(Finish::Dropped);
    assert!(rig.chat.facts().turn == Turn::Idle, "the run is over");
    let text = rig.draw();
    assert!(text.contains("dropped"), "the drop is named:\n{text}");
    rig.chat.listed(Ok(listing_of(&[2])));
    drop(rig.prompts());
    assert_eq!(
        rig.list(),
        (session(1), Some(session(1))),
        "the list's read landed, so ctrl+o reads it again"
    );
}

#[test]
fn a_quit_key_while_a_session_opens_ends_the_chat_at_once_and_the_late_opening_asks_nothing() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.list();
    rig.pick(&[2], 0);
    rig.key(Key::ctrl('d'));
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Ok),
        "a quit is never held behind the opening"
    );
    rig.typed("x");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat
        .opened(Ok((session(2), Replay::default(), Held::Empty)));
    assert!(
        rig.chat.actions().is_empty(),
        "nothing is read or run after the end"
    );
}

#[test]
fn a_run_whose_end_events_were_lost_still_ends_its_turn_on_screen_stopped_once_its_token_fired() {
    for esc in [false, true] {
        let mut rig = Rig::new();
        let cancel = rig.send("first");
        rig.core(&delta("Partial"));
        if esc {
            rig.key(Key::plain(KeyCode::Esc));
            assert!(cancel.is_cancelled(), "Esc fires the run's token");
        }
        let stop = if esc { Stop::Cancelled } else { Stop::EndTurn };
        rig.chat.run_done(Finish::Returned(Ok(run_end(stop))));
        let text = rig.draw();
        assert_eq!(
            text.contains("stopped"),
            esc,
            "the turn is marked stopped only when its token fired:\n{text}"
        );
        rig.typed("second");
        rig.key(Key::plain(KeyCode::Enter));
        let prompts = rig.prompts();
        assert_eq!(
            prompts
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>(),
            ["second"],
            "the turn on screen is over, so Enter sends"
        );
    }
}

#[test]
fn a_read_refused_busy_keeps_its_resume_card_for_the_read_after_the_run() {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::Reopened(Held::Empty)));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Refresh { card: true, .. }]),
        "a reopened session's first read shows its card: {actions:?}"
    );
    rig.typed("x");
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Prompt { .. }]),
        "a message starts beside the read: {actions:?}"
    );
    rig.chat.refreshed(Err(SessionError::Busy {
        session: session(1),
    }));
    assert!(
        rig.chat.actions().is_empty(),
        "a read beside the run is refused, so it waits for the run"
    );
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    rig.end(Stop::EndTurn);
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh { card: true, .. }, Action::ReadBranch]
        ),
        "asked again once the run returns, with its card: {actions:?}"
    );
}

#[test]
fn an_edit_sent_while_the_tree_is_read_branches_from_the_tree_read_and_esc_drops_it() {
    for esc in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        rig.typed("x");
        rig.key(Key::plain(KeyCode::Enter));
        assert!(matches!(
            rig.chat.actions().as_slice(),
            [Action::Prompt { .. }]
        ));
        rig.core(&Event::RunStarted {
            how: RunStart::Prompt,
            engine: engine(),
        });
        rig.end(Stop::EndTurn);
        assert!(
            matches!(
                rig.chat.actions().as_slice(),
                [Action::Refresh { .. }, Action::ReadBranch]
            ),
            "the tree after the run is read"
        );
        rig.choose(0, Key::char('e'));
        rig.typed(" again");
        rig.key(Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        assert!(
            actions.is_empty(),
            "the edit waits for the tree being read: {actions:?}"
        );
        if esc {
            rig.key(Key::plain(KeyCode::Esc));
        }
        let mut read = two_turns(&Target::Switch(head("b1")));
        if let Some(choice) = read.choices.get_mut(&NodeId(2)) {
            choice.edit = Some(entry(30));
        }
        rig.chat.refreshed(Ok(Refreshed {
            shown: read,
            tip: Some(entry(20)),
            ..Refreshed::default()
        }));
        let actions = rig.chat.actions();
        if esc {
            assert!(
                actions.is_empty(),
                "the stopped edit is dropped: {actions:?}"
            );
            rig.typed("y");
            rig.key(Key::plain(KeyCode::Enter));
            assert_eq!(
                rig.prompts().len(),
                1,
                "its turn ended on screen, so Enter sends"
            );
        } else {
            assert!(
                matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(30)),
                "the branch point comes from the tree read: {actions:?}"
            );
        }
    }
}

#[test]
fn esc_after_the_run_s_end_event_and_before_its_future_returns_stops_nothing() {
    let mut rig = Rig::new();
    let cancel = rig.send("first");
    rig.core(&delta("Done."));
    rig.core(&Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    });
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        !cancel.is_cancelled(),
        "the turn on screen is over: Esc has nothing to stop"
    );
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
    let text = rig.draw();
    assert!(
        !text.contains("stopped"),
        "nothing is marked stopped:\n{text}"
    );
    assert!(rig.chat.facts().turn == Turn::Idle, "the run is over");
}

#[test]
fn a_read_that_lands_while_a_run_is_on_is_taken_and_the_run_s_end_reads_again() {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    assert!(matches!(
        rig.chat.actions().as_slice(),
        [Action::Refresh { .. }]
    ));
    rig.typed("x");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(matches!(
        rig.chat.actions().as_slice(),
        [Action::Prompt { .. }]
    ));
    rig.chat.refreshed(Ok(Refreshed::default()));
    assert!(
        rig.chat.actions().is_empty(),
        "the read landed before the run took the state: nothing more is read beside the run"
    );
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    rig.end(Stop::EndTurn);
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh { card: false, .. }, Action::ReadBranch]
        ),
        "the run's end reads the tree again: {actions:?}"
    );
}

#[test]
fn a_signal_while_a_session_opens_ends_the_chat_at_once_and_the_late_opening_asks_nothing() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.list();
    rig.pick(&[2], 0);
    rig.signal(Exit::HungUp);
    assert_eq!(rig.chat.ending(), Some(Exit::HungUp), "no run is on");
    rig.chat
        .opened(Ok((session(2), Replay::default(), Held::Empty)));
    assert!(
        rig.chat.actions().is_empty(),
        "an opening that lands after the end reads nothing"
    );
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::HungUp),
        "the first exit stands"
    );
}

#[test]
fn esc_while_an_edit_s_branch_is_made_ends_its_turn_and_the_branch_stands_drawn() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(0, Key::char('e'));
    rig.typed(" again");
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(10)),
        "the edit's branch: {actions:?}"
    );
    rig.key(Key::plain(KeyCode::Esc));
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(10),
        entry: entry(15),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh {
                moved: Some(Moved::Branched { .. }),
                ..
            }]
        ),
        "the branch stands and is drawn; the edited text is not sent: {actions:?}"
    );
    assert!(rig.chat.facts().turn == Turn::Idle, "no run is on");
}

fn switched() -> Refreshed {
    Refreshed {
        shown: two_turns(&Target::Switch(head("b1"))),
        tip: Some(entry(20)),
        ..Refreshed::default()
    }
}

impl Rig {
    fn run_end_drawn(&mut self) {
        drop(self.send("x"));
        self.core(&Event::RunEnded {
            stop: Stop::EndTurn,
            turns: 1,
        });
        assert!(
            self.chat.actions().is_empty(),
            "nothing is asked before the run returns"
        );
    }

    fn run_read_out(&mut self) {
        drop(self.send("x"));
        self.end(Stop::EndTurn);
        let read = self.chat.actions();
        assert!(
            matches!(
                read.as_slice(),
                [Action::Refresh { .. }, Action::ReadBranch]
            ),
            "the tree after the run is read: {read:?}"
        );
    }

    fn switch_lands(&mut self) {
        self.core(&Event::HeadSwitched {
            from: head("main"),
            head: head("b1"),
            to: entry(13),
            entry: entry(14),
            price: no_floor(),
        });
        self.chat.move_done(Ok(()));
        let read = self.chat.actions();
        assert!(
            matches!(read.as_slice(), [Action::Refresh { moved: Some(_), .. }]),
            "the read that draws the switch: {read:?}"
        );
        self.chat.refreshed(Ok(Refreshed {
            shown: at_one(&Target::Switch(head("b1"))),
            ..Refreshed::default()
        }));
    }
}

#[test]
fn enter_in_the_tree_while_the_tree_is_read_goes_once_it_lands_where_the_screen_said() {
    for landed_first in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        rig.run_read_out();
        if landed_first {
            rig.chat.refreshed(Ok(switched()));
            assert!(rig.chat.actions().is_empty());
        }
        rig.choose(1, Key::plain(KeyCode::Enter));
        let mut actions = rig.chat.actions();
        rig.typed("held");
        rig.key(Key::plain(KeyCode::Enter));
        assert!(
            rig.chat.actions().is_empty(),
            "what is typed after the Enter waits for its move"
        );
        if !landed_first {
            assert!(
                actions.is_empty(),
                "no bell: the move waits for the read that is out: {actions:?}"
            );
            rig.chat.refreshed(Ok(switched()));
            actions = rig.chat.actions();
        }
        assert!(
            matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("b1")),
            "turn one's Enter as the tree read says it (landed first: {landed_first}): {actions:?}"
        );
        rig.switch_lands();
        let prompts = rig.prompts();
        assert_eq!(
            prompts
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>(),
            ["held"],
            "the message typed after the Enter goes once the switch is drawn"
        );
    }
}

#[test]
fn enter_and_r_in_the_tree_after_a_run_s_end_is_drawn_go_once_its_future_and_its_read_are_back() {
    for (retry, what) in [(false, "the switch"), (true, "the retry's branch")] {
        let key = if retry {
            Key::char('r')
        } else {
            Key::plain(KeyCode::Enter)
        };
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        rig.run_end_drawn();
        rig.choose(1, key);
        assert!(
            rig.chat.actions().is_empty(),
            "{what} waits for the run's future, no bell"
        );
        rig.chat
            .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
        let read = rig.chat.actions();
        assert!(
            matches!(
                read.as_slice(),
                [Action::Refresh { .. }, Action::ReadBranch]
            ),
            "then for the tree read after it: {read:?}"
        );
        rig.chat.refreshed(Ok(switched()));
        let actions = rig.chat.actions();
        let moved = if retry {
            matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(9))
        } else {
            matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("b1"))
        };
        assert!(moved, "{what} goes once the read lands: {actions:?}");
    }
}

#[test]
fn r_in_the_tree_while_the_tree_is_read_retries_once_it_lands_and_the_retried_turn_runs() {
    for landed_first in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.run_read_out();
        if landed_first {
            rig.chat.refreshed(Ok(switched()));
        }
        rig.choose(1, Key::char('r'));
        let mut actions = rig.chat.actions();
        if !landed_first {
            assert!(actions.is_empty(), "no bell: {actions:?}");
            rig.chat.refreshed(Ok(switched()));
            actions = rig.chat.actions();
        }
        assert!(
            matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(9)),
            "the retry's branch (landed first: {landed_first}): {actions:?}"
        );
        rig.core(&Event::Branched {
            head: head("b1"),
            at: entry(9),
            entry: entry(15),
            price: no_floor(),
        });
        rig.chat.move_done(Ok(()));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Resume { cancel, woken: false }] if !cancel.is_cancelled()),
            "the request is sent again: {actions:?}"
        );
    }
}

#[test]
fn a_waiting_move_wrong_once_its_turn_comes_rings_and_gives_what_was_typed_back_as_a_draft() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.run_read_out();
    rig.choose(2, Key::plain(KeyCode::Enter));
    rig.typed("after");
    rig.key(Key::plain(KeyCode::Enter));
    rig.typed("more");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(
        rig.chat.actions().is_empty(),
        "the branch to the root waits"
    );
    let mut shown = two_turns(&Target::Branch(entry(12)));
    shown.unused = None;
    rig.chat.refreshed(Ok(Refreshed {
        shown,
        ..Refreshed::default()
    }));
    let actions = rig.chat.actions();
    assert!(
        rang(&actions),
        "the bell now, and nothing typed after it is sent down the path it was leaving: {actions:?}"
    );
    let text = rig.draw();
    assert!(
        text.contains("› after"),
        "what was typed is the composer's draft:\n{text}"
    );
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Prompt { text, .. }] if text == "after\nmore"),
        "the person sends it when they choose: {actions:?}"
    );
}

#[test]
fn ctrl_o_after_a_run_s_end_is_drawn_lists_whether_its_future_or_the_list_comes_first() {
    for list_first in [false, true] {
        let mut rig = Rig::with_tree(Shown::default());
        rig.run_end_drawn();
        assert_eq!(
            rig.list(),
            (session(1), Some(session(1))),
            "the list's read starts beside the run's end: no bell"
        );
        if list_first {
            rig.chat.listed(Ok(listing_of(&[2])));
        }
        rig.chat
            .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
        if !list_first {
            rig.chat.listed(Ok(listing_of(&[2])));
        }
        let actions = rig.chat.actions();
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Refresh { .. }, Action::ReadBranch]
            ),
            "the tree after the run, and no bell: {actions:?}"
        );
        let text = rig.draw();
        assert!(
            text.contains("session number 2"),
            "the list is open (list first: {list_first}):\n{text}"
        );
    }
}

#[test]
fn ctrl_o_typed_while_a_session_opens_lists_beside_the_opened_one_s_first_read() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.list();
    rig.pick(&[2], 0);
    rig.key(Key::ctrl('o'));
    assert!(rig.chat.actions().is_empty(), "held while it opens");
    rig.chat
        .opened(Ok((session(2), Replay::default(), Held::Empty)));
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh { card: true, .. }, Action::List { current, .. }] if *current == session(2)
        ),
        "the opened session's first read and, beside it, the list of the others: {actions:?}"
    );
    rig.chat.listed(Ok(listing_of(&[1])));
    let text = rig.draw();
    assert!(
        text.contains("session number 1"),
        "the list is open:\n{text}"
    );
}

#[test]
fn enter_on_a_card_while_the_tree_is_read_opens_once_it_lands() {
    for landed_first in [false, true] {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        drop(rig.chat.actions());
        rig.list();
        rig.chat.listed(Ok(listing_of(&[2])));
        if landed_first {
            rig.chat.refreshed(Ok(Refreshed::default()));
        }
        rig.key(Key::plain(KeyCode::Enter));
        let mut actions = rig.chat.actions();
        rig.typed("hi");
        rig.key(Key::plain(KeyCode::Enter));
        if !landed_first {
            assert!(
                actions.is_empty() && rig.chat.actions().is_empty(),
                "the opening and what is typed after it wait for the read: {actions:?}"
            );
            rig.chat.refreshed(Ok(Refreshed::default()));
            actions = rig.chat.actions();
        }
        assert!(
            matches!(actions.as_slice(), [Action::Open { session: chosen, .. }] if chosen.session() == session(2)),
            "the card's session opens (landed first: {landed_first}): {actions:?}"
        );
        rig.chat
            .opened(Ok((session(2), Replay::default(), Held::Empty)));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Refresh { .. }, Action::Prompt { text, .. }] if text == "hi"),
            "the message goes to the opened session: {actions:?}"
        );
    }
}

#[test]
fn keys_after_ctrl_o_are_the_composer_s_until_the_list_is_on_screen() {
    for list_first in [true, false] {
        let mut rig = Rig::with_tree(Shown::default());
        rig.list();
        if list_first {
            rig.chat.listed(Ok(listing_of(&[2])));
        }
        rig.typed("hi");
        rig.key(Key::plain(KeyCode::Enter));
        let typed = rig.chat.actions();
        rig.chat.listed(Ok(listing_of(&[2])));
        let landed = rig.chat.actions();
        let text = rig.draw();
        if list_first {
            assert!(
                matches!(typed.as_slice(), [Action::Bytes(_), Action::Open { session: chosen, .. }] if chosen.session() == session(2)),
                "the list on screen rings for the paste and takes the keys: Enter opens its card: {typed:?}"
            );
        } else {
            assert!(
                matches!(typed.as_slice(), [Action::Prompt { text, .. }] if text == "hi"),
                "the composer takes them: the text is sent: {typed:?}"
            );
            assert!(
                landed.is_empty() && !text.contains("session number 2"),
                "and the list that lands after is not shown, with no bell: {landed:?}\n{text}"
            );
        }
    }
}

#[test]
fn an_edit_sent_after_a_run_s_end_is_drawn_branches_alone_and_the_tree_is_read_after_the_branch() {
    for refused in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        rig.run_end_drawn();
        rig.choose(0, Key::char('e'));
        rig.typed(" again");
        rig.key(Key::plain(KeyCode::Enter));
        assert!(rig.chat.actions().is_empty(), "the edit waits for the run");
        rig.chat
            .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Branch { at, .. }, Action::ReadBranch] if *at == entry(10)),
            "the edit's branch alone: no read races it for the session: {actions:?}"
        );
        if refused {
            rig.chat.move_done(Err(SessionError::HeadExists {
                head: head("b1"),
                at: entry(10),
            }));
            let actions = rig.chat.actions();
            assert!(
                matches!(actions.as_slice(), [Action::Refresh { moved: None, .. }]),
                "the read owed to the branch goes when it ends: {actions:?}"
            );
            continue;
        }
        rig.core(&Event::Branched {
            head: head("b1"),
            at: entry(10),
            entry: entry(15),
            price: no_floor(),
        });
        rig.chat.move_done(Ok(()));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Prompt { text, .. }] if text == "two again"),
            "the edited text runs on the branch, and the read waits for its run: {actions:?}"
        );
        rig.core(&Event::RunStarted {
            how: RunStart::Prompt,
            engine: engine(),
        });
        rig.end(Stop::EndTurn);
        let actions = rig.chat.actions();
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Refresh { .. }, Action::ReadBranch]
            ),
            "one read, after the edit's run: {actions:?}"
        );
    }
}

#[test]
fn esc_then_a_refused_edit_branch_takes_its_breadcrumb_away() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::char('e'));
    rig.typed(" again");
    rig.key(Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    let text = rig.draw();
    assert!(crumb(&text, "start › one again"), "ahead:\n{text}");
    rig.key(Key::plain(KeyCode::Esc));
    rig.chat.move_done(Err(SessionError::HeadExists {
        head: head("b1"),
        at: entry(8),
    }));
    let text = rig.draw();
    assert!(
        !text.contains(" › "),
        "refused after a stop: back where the conversation is, as without one:\n{text}"
    );
}

#[test]
fn what_was_typed_behind_a_move_stands_in_the_composer_when_the_chat_ends() {
    for is_dropped in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.choose(1, Key::plain(KeyCode::Enter));
        assert_eq!(rig.chat.actions().len(), 1, "the move is out");
        rig.typed("behind");
        rig.signal(Exit::Terminated);
        if is_dropped {
            rig.chat.move_dropped();
        } else {
            rig.chat.move_done(Ok(()));
        }
        assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
        let last = rig.chat.finish();
        rig.screen.feed(&last);
        let text = rig.draw();
        assert!(
            text.contains("› behind") && text.contains("not_sent"),
            "dropped: {is_dropped}\n{text}"
        );
    }
}

#[test]
fn a_quit_while_a_move_is_out_waits_for_its_end_within_its_grace_and_the_end_starts_nothing() {
    for (key, refused) in [
        (Key::char('r'), false),
        (Key::plain(KeyCode::Enter), false),
        (Key::plain(KeyCode::Enter), true),
    ] {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.choose(1, key);
        let leave = match rig.chat.actions().as_slice() {
            [Action::Branch { leave, .. }] => leave.clone(),
            other => panic!("the move: {other:?}"),
        };
        assert!(!leave.is_cancelled(), "no grace runs before a quit");
        rig.key(Key::ctrl('d'));
        assert!(
            leave.is_cancelled(),
            "the quit starts the move's grace ({key:?})"
        );
        assert_eq!(
            rig.chat.ending(),
            None,
            "the chat waits for the move, so the exit knows whether it happened ({key:?})"
        );
        rig.signal(Exit::Terminated);
        if refused {
            rig.chat.move_done(Err(SessionError::HeadExists {
                head: head("b1"),
                at: entry(12),
            }));
        } else {
            rig.core(&Event::Branched {
                head: head("b1"),
                at: entry(9),
                entry: entry(15),
                price: no_floor(),
            });
            rig.chat.move_done(Ok(()));
        }
        assert_eq!(
            rig.chat.ending(),
            Some(Exit::Ok),
            "then it ends, with the first exit asked ({key:?}, refused: {refused})"
        );
        assert!(
            rig.chat.actions().is_empty(),
            "no retried request is spawned, nothing is read"
        );
        if refused {
            let text = rig.draw();
            assert!(
                text.contains("head_exists"),
                "the refusal is on the last screen:\n{text}"
            );
        }
    }
}

#[test]
fn a_move_the_chat_was_quit_behind_dropped_at_the_end_of_its_grace_ends_the_chat_saying_so() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.signal(Exit::HungUp);
    assert_eq!(rig.chat.ending(), None, "the move is waited for");
    rig.chat.move_dropped();
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::HungUp),
        "the grace ended: the chat ends with the quit's exit"
    );
    let text = rig.draw();
    assert!(
        text.contains("the move did not end within its grace") && text.contains("(dropped)"),
        "and the last screen says the move's end is not known, the name last:\n{text}"
    );
}

#[test]
fn a_key_that_does_not_quit_on_the_screen_as_it_stands_waits_in_order() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.typed("draft");
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.key(Key::ctrl('d'));
    assert_eq!(
        rig.chat.ending(),
        None,
        "ctrl+d on the composer the screen shows with text does not quit"
    );
    rig.key(Key::ctrl('c'));
    assert_eq!(rig.chat.ending(), None, "nor does ctrl+c there");
    rig.switch_lands();
    assert_eq!(rig.chat.ending(), None, "handed on in order: no quit");
    let text = rig.draw();
    assert!(
        !text.contains("› draft"),
        "ctrl+c cleared the composer once the switch was drawn:\n{text}"
    );
}

#[test]
fn a_quit_handed_on_after_a_retried_request_was_asked_withdraws_it_and_ends_at_once() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.typed("x");
    rig.choose(1, Key::char('r'));
    drop(rig.chat.actions());
    rig.key(Key::plain(KeyCode::Backspace));
    rig.key(Key::ctrl('d'));
    assert_eq!(
        rig.chat.ending(),
        None,
        "the screen shows text: ctrl+d waits behind the Backspace"
    );
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(9),
        entry: entry(15),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.ending(), Some(Exit::Ok), "handed on, it quits");
    assert!(
        rig.chat.actions().is_empty(),
        "and the retried request it came after is withdrawn, never spawned"
    );
}

#[test]
fn a_failed_read_ends_a_waiting_edit_with_its_row_and_the_edit_s_branch_never_goes() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.run_read_out();
    rig.choose(0, Key::char('e'));
    rig.typed(" again");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(rig.chat.actions().is_empty(), "the edit waits for the read");
    rig.chat.refreshed(Err(SessionError::Locked {
        session: session(1),
        holder: None,
    }));
    let actions = rig.chat.actions();
    assert!(actions.is_empty(), "no branch after the row: {actions:?}");
    let text = rig.draw();
    assert!(text.contains("locked"), "the row:\n{text}");
    rig.typed("y");
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Prompt { text, .. }] if text == "y"),
        "the turn on screen is over: Enter sends: {actions:?}"
    );
}

#[test]
fn a_signal_after_a_run_s_end_is_drawn_waits_for_its_future_and_one_after_it_ends_at_once() {
    let mut rig = Rig::new();
    let cancel = rig.send("go");
    rig.core(&Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    });
    rig.signal(Exit::Terminated);
    assert!(cancel.is_cancelled(), "the run's token fires");
    assert_eq!(rig.chat.ending(), None, "and the chat waits for its future");
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Terminated),
        "then ends with the signal's exit"
    );

    let mut rig = Rig::new();
    drop(rig.send("go"));
    rig.end(Stop::EndTurn);
    rig.signal(Exit::HungUp);
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::HungUp),
        "after the run returned: at once"
    );
}

#[test]
fn a_quit_after_the_runtime_took_the_run_waits_for_it_even_before_the_core_says_it_started() {
    let mut rig = Rig::new();
    rig.typed("go");
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    let cancel = match actions.as_slice() {
        [Action::Prompt { cancel, .. }] => cancel.clone(),
        other => panic!("the run is asked: {other:?}"),
    };
    rig.signal(Exit::Terminated);
    assert!(
        cancel.is_cancelled(),
        "the runtime took the run: its token fires"
    );
    assert_eq!(
        rig.chat.ending(),
        None,
        "and the chat waits for its future, though the core said nothing yet"
    );
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::Cancelled))));
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
}

fn acts(actions: &[Action]) -> bool {
    actions.iter().any(|action| {
        matches!(
            action,
            Action::Switch { .. }
                | Action::Branch { .. }
                | Action::Prompt { .. }
                | Action::Resume { .. }
                | Action::Compact { .. }
        )
    })
}

fn session_two_tree() -> Refreshed {
    let mut shown = two_turns(&Target::Switch(head("s2side")));
    for (node, label) in shown
        .snapshot
        .nodes
        .iter_mut()
        .zip(["alpha", "beta", "gamma"])
    {
        node.label = label.into();
        node.prompt = Some(label.into());
    }
    if let Some(choice) = shown.choices.get_mut(&NodeId(1)) {
        choice.retry = Some((entry(40), 0));
    }
    Refreshed {
        shown,
        tip: Some(entry(41)),
        ..Refreshed::default()
    }
}

impl Rig {
    fn opening_two(&mut self) {
        self.list();
        assert_eq!(self.pick(&[2], 0), session(2));
    }
}

#[test]
fn tree_keys_typed_while_another_session_opens_reach_neither_the_tree_left_nor_the_one_opened() {
    for key in [Key::plain(KeyCode::Enter), Key::char('r')] {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.opening_two();
        rig.choose(1, key);
        assert!(
            rig.chat.actions().is_empty(),
            "held while it opens ({key:?})"
        );
        rig.chat
            .opened(Ok((session(2), Replay::default(), Held::Empty)));
        let at_open = rig.chat.actions();
        assert!(
            matches!(at_open.as_slice(), [Action::Refresh { .. }]),
            "the opened session's tree is read, and nothing else is asked ({key:?}): {at_open:?}"
        );
        rig.chat.refreshed(Ok(session_two_tree()));
        let after = rig.chat.actions();
        assert!(
            !acts(&after),
            "the keys were for the tree of the session left: nothing moves in the one opened ({key:?}): {after:?}"
        );
        assert!(
            !rig.draw().contains("› r"),
            "and nothing reached the composer ({key:?})"
        );
    }
}

#[test]
fn a_tree_opened_as_another_session_opens_shows_only_its_tree_and_enter_acts_on_what_it_showed() {
    for read_first in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.opening_two();
        rig.chat
            .opened(Ok((session(2), Replay::default(), Held::Empty)));
        drop(rig.chat.actions());
        if read_first {
            rig.chat.refreshed(Ok(session_two_tree()));
        }
        rig.key(Key::ctrl('t'));
        rig.key(Key::plain(KeyCode::Up));
        let text = rig.draw();
        assert!(
            !text.contains("one") && !text.contains("two"),
            "no row of the session left (read first: {read_first}):\n{text}"
        );
        if !read_first {
            assert!(
                rig.chat.actions().is_empty(),
                "the keys go to the empty tree, no bell"
            );
            rig.chat.refreshed(Ok(session_two_tree()));
            assert!(
                rig.draw().contains("beta"),
                "the tree read shows in the overlay up"
            );
        }
        rig.key(Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        if read_first {
            assert!(
                matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("s2side")),
                "Enter goes where turn one of the opened session goes: {actions:?}"
            );
        } else {
            assert!(actions.is_empty(), "Enter on where it is: {actions:?}");
        }
    }
}

impl Rig {
    fn run_back(&mut self) -> Vec<Action> {
        self.chat
            .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
        let mut actions = self.chat.actions();
        self.chat.refreshed(Ok(three_turns()));
        actions.extend(self.chat.actions());
        actions
    }
}

fn three_turns() -> Refreshed {
    let mut shown = two_turns(&Target::Branch(entry(12)));
    shown.snapshot.nodes.push(node(3, Some(2), "three", 3));
    shown.snapshot.active = NodeId(3);
    if let Some(choice) = shown.choices.get_mut(&NodeId(2)) {
        choice.target = Target::Branch(entry(13));
    }
    shown.choices.insert(
        NodeId(3),
        Choice {
            target: Target::Switch(head("main")),
            edit: Some(entry(16)),
            retry: Some((entry(17), 2)),
        },
    );
    Refreshed {
        shown,
        tip: Some(entry(21)),
        ..Refreshed::default()
    }
}

#[test]
fn enter_on_where_the_conversation_is_does_nothing_whether_the_run_s_read_lands_before_or_after() {
    for read_first in [false, true] {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.run_end_drawn();
        if read_first {
            let before = rig.run_back();
            assert!(!acts(&before), "{before:?}");
        }
        rig.choose(0, Key::plain(KeyCode::Enter));
        let mut actions = rig.chat.actions();
        if !read_first {
            actions.extend(rig.run_back());
        }
        assert!(
            !acts(&actions) && !rang(&actions),
            "nowhere to go, then or at its turn (read first: {read_first}): {actions:?}"
        );
    }
}

#[test]
fn a_refused_switch_gives_what_was_typed_behind_it_back_as_a_draft() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.typed("after");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat.move_done(Err(SessionError::Locked {
        session: session(1),
        holder: None,
    }));
    let actions = rig.chat.actions();
    assert!(
        !acts(&actions),
        "nothing typed for the place the switch did not reach is sent: {actions:?}"
    );
    let text = rig.draw();
    assert!(
        text.contains("is open in another client")
            && text.contains("(locked)")
            && text.contains("› after"),
        "the refusal, and the text back in the composer:\n{text}"
    );
}

#[test]
fn an_answer_that_comes_after_its_command_was_drawn_is_drawn_with_no_key_pressed() {
    for (wake, drawn) in [
        (
            Wake::Server("endpoint  http://127.0.0.1:1\n".to_owned()),
            "endpoint",
        ),
        (Wake::Said("the log is gone".to_owned()), "the log is gone"),
    ] {
        let mut rig = Rig::with_tree(Shown::default());
        let before = rig.run_until_quiet();
        assert!(!before.contains(drawn), "{before}");
        let now = rig.at();
        rig.chat.wake(wake, now);
        let text = rig.run_until_quiet();
        assert!(text.contains(drawn), "{drawn:?} is not drawn:\n{text}");
    }
}

#[test]
fn a_refused_opening_gives_what_was_typed_while_it_opened_back_as_a_draft() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.opening_two();
    rig.typed("for two");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat.opened(Err(SessionError::Locked {
        session: session(2),
        holder: None,
    }));
    let actions = rig.chat.actions();
    assert!(
        !acts(&actions),
        "the message was typed for the session that did not open: {actions:?}"
    );
    assert!(
        rig.draw().contains("› for two"),
        "it is the composer's draft:\n{}",
        rig.screen.text()
    );
}

#[test]
fn keys_that_move_in_the_list_pressed_before_it_shows_move_in_it_in_both_orders() {
    for listed_first in [false, true] {
        let mut rig = Rig::with_tree(Shown::default());
        rig.list();
        if listed_first {
            rig.chat.listed(Ok(listing_of(&[2, 3])));
        }
        rig.key(Key::plain(KeyCode::Down));
        if !listed_first {
            assert!(rig.chat.actions().is_empty(), "the key waits for the list");
            rig.chat.listed(Ok(listing_of(&[2, 3])));
        }
        rig.key(Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Open { session: chosen, .. }] if chosen.session() == session(3)),
            "↓ moved to the second card (listed first: {listed_first}): {actions:?}"
        );
    }
}

#[test]
fn ctrl_o_and_a_key_that_moves_typed_behind_a_switch_show_the_list_moved() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.key(Key::ctrl('o'));
    rig.key(Key::plain(KeyCode::Down));
    rig.switch_lands();
    let asked = rig.chat.actions();
    assert!(
        matches!(asked.as_slice(), [Action::List { .. }]),
        "handed on once the switch is drawn, ctrl+o asks the list: {asked:?}"
    );
    rig.chat.listed(Ok(listing_of(&[2, 3])));
    assert!(
        rig.draw().contains("session number 3"),
        "the list shows:\n{}",
        rig.screen.text()
    );
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Open { session: chosen, .. }] if chosen.session() == session(3)),
        "on the card ↓ moved to: {actions:?}"
    );
}

#[test]
fn keys_held_for_a_list_go_with_it_when_it_cannot_be_read_and_a_key_that_types_withdraws_it() {
    let mut rig = Rig::with_tree(Shown::default());
    drop(rig.send("recalled"));
    rig.end(Stop::EndTurn);
    drop(rig.chat.actions());
    rig.chat.refreshed(Ok(Refreshed::default()));
    rig.list();
    rig.key(Key::plain(KeyCode::Up));
    rig.chat.listed(Err(SessionError::Locked {
        session: session(1),
        holder: None,
    }));
    let text = rig.draw();
    assert!(
        text.contains("is open in another client")
            && text.contains("(locked)")
            && text.matches("› recalled").count() == 1,
        "the refusal, and the key dropped with the list (the message is on screen once, as sent):\n{text}"
    );
    let mut rig = Rig::with_tree(Shown::default());
    rig.list();
    rig.key(Key::plain(KeyCode::Down));
    rig.keyed("a");
    rig.chat.listed(Ok(listing_of(&[2, 3])));
    let text = rig.draw();
    assert!(
        !text.contains("session number 2") && text.contains("› a"),
        "no list; the composer had the keys:\n{text}"
    );
}

#[test]
fn a_quit_key_typed_behind_held_text_waits_with_it_and_is_judged_on_the_screen_it_lands_on() {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.keyed("abc");
    rig.key(Key::ctrl('c'));
    assert_eq!(rig.chat.ending(), None, "ctrl+c waits behind the text");
    rig.switch_lands();
    assert_eq!(rig.chat.ending(), None, "handed on, it clears the text");
    assert!(!rig.draw().contains("› abc"), "{}", rig.screen.text());
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.typed("hello");
    rig.key(Key::plain(KeyCode::Enter));
    rig.key(Key::ctrl('d'));
    assert_eq!(rig.chat.ending(), None, "ctrl+d waits behind the message");
    rig.switch_lands();
    assert_eq!(rig.chat.ending(), Some(Exit::Ok), "then quits");
    assert!(!acts(&rig.chat.actions()), "the run was never spawned");
    let text = rig.draw();
    assert!(
        text.contains("not_sent"),
        "the echoed message is marked as not sent:\n{text}"
    );
}

#[test]
fn a_quit_key_before_any_held_text_ends_the_chat_as_it_comes() {
    for (before, what) in [
        (None, "nothing"),
        (Some(Key::plain(KeyCode::Left)), "a key that does not type"),
    ] {
        let mut rig = Rig::with_tree(Shown::default());
        rig.opening_two();
        if let Some(key) = before {
            rig.key(key);
        }
        rig.key(Key::ctrl('d'));
        assert_eq!(
            rig.chat.ending(),
            Some(Exit::Ok),
            "with {what} held, ctrl+d on the empty composer ends the chat at once"
        );
        rig.typed("late");
        rig.chat
            .opened(Ok((session(2), Replay::default(), Held::Empty)));
        assert!(
            !acts(&rig.chat.actions()),
            "and nothing typed after it goes anywhere"
        );
    }
}

fn branched_at(actions: &[Action]) -> Option<EntryId> {
    actions.iter().find_map(|action| match action {
        Action::Branch { at, .. } => Some(*at),
        Action::Bytes(_)
        | Action::Prompt { .. }
        | Action::Shell { .. }
        | Action::Connect { .. }
        | Action::Resume { .. }
        | Action::Compact { .. }
        | Action::Switch { .. }
        | Action::RecordMode { .. }
        | Action::Refresh { .. }
        | Action::List { .. }
        | Action::Open { .. }
        | Action::Edit { .. }
        | Action::Tell(_)
        | Action::Jobs(_)
        | Action::Files
        | Action::Memory
        | Action::Server { .. }
        | Action::EditTodo { .. }
        | Action::ReadBranch
        | Action::ReadHistory
        | Action::Remember { .. }
        | Action::New => None,
    })
}

#[test]
fn r_where_the_conversation_is_and_r_on_a_chosen_turn_retry_the_same_answer_in_every_order() {
    let cases = [
        (0, 0, entry(17)),
        (0, 1, entry(17)),
        (0, 2, entry(17)),
        (1, 1, entry(9)),
        (1, 2, entry(9)),
    ];
    for (up, lands, retried) in cases {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.run_end_drawn();
        let mut actions = Vec::new();
        if lands == 0 {
            actions.extend(rig.run_back());
        }
        rig.key(Key::ctrl('t'));
        for _ in 0..up {
            rig.key(Key::plain(KeyCode::Up));
        }
        if lands == 1 {
            actions.extend(rig.run_back());
        }
        rig.key(Key::char('r'));
        actions.extend(rig.chat.actions());
        if lands == 2 {
            actions.extend(rig.run_back());
        }
        assert_eq!(
            branched_at(&actions),
            Some(retried),
            "up {up}, the read landing in gap {lands}: {actions:?}"
        );
        assert!(!rang(&actions), "up {up}, gap {lands}: {actions:?}");
    }
}

#[test]
fn a_draft_gives_back_the_text_and_never_replays_a_quit_or_a_tree_key() {
    for refused in [true, false] {
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        rig.choose(1, Key::plain(KeyCode::Enter));
        drop(rig.chat.actions());
        rig.keyed("xyz");
        rig.key(Key::plain(KeyCode::Enter));
        rig.key(Key::ctrl('c'));
        assert_eq!(rig.chat.ending(), None, "held behind the text");
        let prompts = if refused {
            rig.chat.move_done(Err(SessionError::Locked {
                session: session(1),
                holder: None,
            }));
            rig.prompts()
        } else {
            rig.switch_lands();
            rig.prompts()
        };
        let sent: Vec<String> = prompts.into_iter().map(|(text, _)| text).collect();
        let text = rig.draw();
        assert_eq!(rig.chat.ending(), None, "refused: {refused}");
        if refused {
            assert!(sent.is_empty(), "{sent:?}");
            assert!(text.contains("› xyz"), "the draft keeps the text:\n{text}");
        } else {
            assert_eq!(sent, ["xyz"], "landed, the message goes");
        }
    }
    for tree_keys in [
        vec![Key::ctrl('t'), Key::char('r')],
        vec![
            Key::ctrl('t'),
            Key::plain(KeyCode::Up),
            Key::plain(KeyCode::Enter),
        ],
        vec![Key::ctrl('t'), Key::char('x'), Key::plain(KeyCode::Esc)],
    ] {
        let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
        rig.choose(1, Key::plain(KeyCode::Enter));
        drop(rig.chat.actions());
        for key in &tree_keys {
            rig.key(*key);
        }
        rig.keyed("ab");
        rig.chat.move_done(Err(SessionError::Locked {
            session: session(1),
            holder: None,
        }));
        let actions = rig.chat.actions();
        assert!(
            !acts(&actions),
            "{tree_keys:?} acts on nothing: {actions:?}"
        );
        let text = rig.draw();
        assert!(
            text.contains("› ab") && !text.contains("› xab"),
            "{tree_keys:?}: the text typed for the composer is the draft:\n{text}"
        );
    }
}

#[test]
fn each_kind_of_held_input_is_given_back_or_dropped_as_its_place_reads_it() {
    use super::job::{Drafted, Place, drafted};
    let (composer, tree) = (Place::Composer, Place::Tree);
    let key = |key: Key| Msg::Key(key);
    let plain = |code: KeyCode| Msg::Key(Key::plain(code));
    let paste = || Msg::Paste { text: "p".into() };
    let alt_enter = Key {
        code: KeyCode::Enter,
        mods: Mods {
            alt: true,
            ..Mods::default()
        },
    };
    let text = [
        key(Key::char('a')),
        key(Key::ctrl('w')),
        key(alt_enter),
        plain(KeyCode::Backspace),
        paste(),
    ];
    for message in text {
        assert_eq!(
            drafted(&message, composer),
            (Drafted::Text, composer),
            "{message:?}"
        );
    }
    // RE-PIN(2026-12-10): (tongs71): ↑ and ↓ were `Dropped`, which made a held ↑ in a multi-line draft a no-op where
    // typing it moves a row. The composer's table says they move the caret, so a draft replays them (the sequences test
    // below, over every key the composer binds, holds the equivalence).
    for message in [
        plain(KeyCode::Left),
        plain(KeyCode::Up),
        plain(KeyCode::Down),
        key(Key::ctrl('a')),
    ] {
        assert_eq!(
            drafted(&message, composer),
            (Drafted::Cursor, composer),
            "{message:?}"
        );
    }
    let enter = plain(KeyCode::Enter);
    assert_eq!(drafted(&enter, composer), (Drafted::Send, composer));
    let dropped = [
        key(Key::ctrl('d')),
        key(Key::ctrl('o')),
        key(Key::ctrl('g')),
    ];
    for message in dropped {
        assert_eq!(
            drafted(&message, composer),
            (Drafted::Dropped, composer),
            "{message:?}"
        );
    }
    for message in [key(Key::ctrl('c')), plain(KeyCode::Esc)] {
        assert_eq!(
            drafted(&message, composer),
            (Drafted::Interrupt, composer),
            "{message:?}"
        );
    }
    let opens = key(Key::ctrl('t'));
    assert_eq!(drafted(&opens, composer), (Drafted::Dropped, tree));
    for message in [key(Key::char('j')), paste(), plain(KeyCode::Up)] {
        assert_eq!(
            drafted(&message, tree),
            (Drafted::Dropped, tree),
            "{message:?}"
        );
    }
    let closes = [
        key(Key::char('r')),
        key(Key::char('e')),
        key(Key::char('q')),
        plain(KeyCode::Enter),
        key(Key::ctrl('c')),
    ];
    for message in closes {
        assert_eq!(
            drafted(&message, tree),
            (Drafted::Dropped, composer),
            "{message:?}"
        );
    }
    let resize = Msg::Resize { cols: 90, rows: 30 };
    assert_eq!(drafted(&resize, tree), (Drafted::Terminal, tree));
    let focus = Msg::Focus { focused: true };
    assert_eq!(drafted(&focus, composer), (Drafted::Terminal, composer));
}

#[test]
fn a_quit_leaves_a_row_on_every_message_on_screen_it_will_never_send() {
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.run_end_drawn();
    rig.typed("next");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(rig.chat.actions().is_empty(), "it waits for the run");
    rig.key(Key::ctrl('d'));
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
    assert!(!acts(&rig.chat.actions()));
    assert_eq!(rig.chat.ending(), Some(Exit::Ok));
    let text = rig.draw();
    assert!(
        text.contains("› next") && text.contains("not_sent"),
        "the echo is marked as never sent:\n{text}"
    );
    let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::char('e'));
    rig.typed(" again");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(
        matches!(rig.chat.actions().as_slice(), [Action::Branch { .. }]),
        "the edit's branch is out"
    );
    rig.key(Key::ctrl('d'));
    rig.chat.move_done(Ok(()));
    assert!(!acts(&rig.chat.actions()), "nothing is sent after the quit");
    assert_eq!(rig.chat.ending(), Some(Exit::Ok));
    let text = rig.draw();
    assert!(
        text.contains("not_sent"),
        "the edit is marked as never sent:\n{text}"
    );
}

#[test]
fn a_tree_whose_first_read_failed_shows_why_and_an_empty_one_says_it_is_read() {
    for key_first in [true, false] {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        drop(rig.chat.actions());
        if key_first {
            rig.key(Key::ctrl('t'));
            let text = rig.draw();
            assert!(
                text.contains("reading the tree…"),
                "the empty tree says why:\n{text}"
            );
        }
        rig.chat.refreshed(Err(SessionError::Locked {
            session: session(1),
            holder: None,
        }));
        if !key_first {
            rig.key(Key::ctrl('t'));
        }
        let actions = rig.chat.actions();
        assert!(!acts(&actions), "key first: {key_first}: {actions:?}");
        let text = rig.draw();
        assert!(
            text.contains("is open in another client")
                && text.contains("(locked)")
                && !text.contains("reading the tree…"),
            "the row that says why is on screen, no overlay over it (key first: {key_first}):\n{text}"
        );
    }
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    drop(rig.chat.actions());
    rig.chat.refreshed(Err(SessionError::Locked {
        session: session(1),
        holder: None,
    }));
    drop(rig.send("x"));
    rig.key(Key::ctrl('t'));
    let text = rig.draw();
    assert!(
        text.contains("reading the tree…") && rig.chat.facts().turn == Turn::Running,
        "the overlay opens and the run goes on:\n{text}"
    );
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    drop(rig.chat.actions());
    rig.choose(0, Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(!acts(&actions) && !rang(&actions), "{actions:?}");
    assert!(!rig.draw().contains("reading the tree…"), "closed");
}

const GLEED_IDLE: [&str; 4] = ["     ▗▘   ", "   ▗▟ ▐   ", "  ▟ ▗▗▙   ", "  ▜   ▛   "];
const GLEED_DONE: [&str; 4] = ["     ▗    ", "   ▗▟ ▐   ", "  ▟ ╺╺▙   ", "  ▜   ▛   "];
const GLEED_WAITING: [&str; 4] = ["     ▐    ", "   ▗▟ ▐   ", "  ▟ ▐▐▙   ", "  ▜   ▛   "];
const GLEED_FAILED: [&str; 4] = ["   ▝▖     ", "   ▗▟ ▐   ", "  ▟ ╺╺▙   ", "  ▜   ▛   "];

fn gleed(text: &str) -> Vec<String> {
    const WORDMARK_TOP: &str = "▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘";
    let lines: Vec<&str> = text.lines().collect();
    let Some(top) = lines
        .iter()
        .rposition(|line| line.contains(WORDMARK_TOP))
        .and_then(|at| at.checked_sub(1))
    else {
        return Vec::new();
    };
    lines
        .iter()
        .skip(top)
        .take(4)
        .map(|line| format!("{line:<10}").chars().take(10).collect())
        .collect()
}

#[test]
fn the_header_and_the_resume_card_of_one_opening_say_what_that_opening_read() {
    let warm = UiEvent::Resumed {
        turns: 2,
        warm: Some(Tokens(8_800)),
        will_reread: Some(Tokens(0)),
        seconds: None,
    };
    let cold = UiEvent::Resumed {
        turns: 2,
        warm: Some(Tokens(0)),
        will_reread: Some(Tokens(18_000)),
        seconds: None,
    };
    for (listed, opened, card, pose, says) in [
        (Some(0), Held::Cold, cold, GLEED_WAITING, "  not cached · "),
        (Some(18_000), Held::Warm, warm, GLEED_DONE, "  cached · "),
    ] {
        let mut rig = Rig::with_tree(Shown::default());
        assert_eq!(
            gleed(&rig.draw()),
            GLEED_IDLE,
            "the chat's own header shows what its opening said: a new session holds nothing, Gleed is idle"
        );
        rig.list();
        let chosen = rig.pick_priced(listed);
        rig.chat.opened(Ok((chosen, Replay::default(), opened)));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Refresh { card: true, .. }]),
            "the opening asks for its resume card: {actions:?}"
        );
        rig.chat.refreshed(Ok(Refreshed {
            card: Some(card),
            ..Refreshed::default()
        }));
        let text = rig.draw();
        assert_eq!(
            gleed(&text),
            pose,
            "list card priced {listed:?}, session opened {opened:?}: Gleed is in the opening's pose"
        );
        assert!(
            text.contains(says),
            "and the card says the same, `{says}`:\n{text}"
        );
    }
}

#[test]
fn a_chat_that_starts_on_a_reopened_session_draws_gleed_as_its_opening_says() {
    for (held, pose) in [
        (Held::Warm, GLEED_DONE),
        (Held::Cold, GLEED_WAITING),
        (Held::Unknown, GLEED_FAILED),
    ] {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::Reopened(held)));
        rig.chat.actions();
        assert_eq!(
            gleed(&rig.draw()),
            pose,
            "{held:?}: the first header shows what the start worked out for the session it reopened"
        );
    }
}

fn turn_of_3s(motion: Motion, focused: bool, usage: Usage, verdict: Verdict) -> String {
    let mut rig = Rig::with_motion(motion);
    if !focused {
        rig.read(Msg::Focus { focused: false }, rig.now);
    }
    rig.send("hello");
    rig.now += 3_000;
    rig.core(&delta("Hi."));
    rig.core(&turn_ended(usage, verdict, answered()));
    rig.end(Stop::EndTurn);
    rig.run_until_quiet()
}

#[test]
fn the_tick_that_ends_the_cooling_ember_draws_the_words_it_leaves_with_or_without_counts() {
    let silent = || Usage {
        reused: Reused::NotReported,
        completion: None,
    };
    for focused in [true, false] {
        let text = turn_of_3s(Motion::Full, focused, silent(), Verdict::NotReported);
        assert!(
            text.contains("done in 3s"),
            "no counts, focused {focused}: the last screen says how long the turn took:\n{text}"
        );
        let text = turn_of_3s(Motion::Full, focused, reported(120, 100), Verdict::NoFloor);
        assert!(
            text.contains("done in 3s"),
            "with counts, focused {focused}:\n{text}"
        );
    }
}

#[test]
fn the_last_screen_of_a_moving_terminal_is_the_screen_of_one_that_does_not_move() {
    for (prompt, cached) in [(120, 100), (130, 120)] {
        let moving = turn_of_3s(
            Motion::Full,
            true,
            reported(prompt, cached),
            Verdict::NoFloor,
        );
        let still = turn_of_3s(
            Motion::Reduced,
            true,
            reported(prompt, cached),
            Verdict::NoFloor,
        );
        assert_eq!(
            moving, still,
            "the meter's and the ember's last frames are the end states"
        );
    }
}

#[test]
fn the_breadcrumb_glows_for_a_move_and_its_last_frame_is_drawn() {
    let mut rig = Rig::with_tree_in(Motion::Full, two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(12),
        entry: entry(13),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    drop(rig.chat.actions());
    let now = rig.at();
    rig.chat.wake(
        Wake::Refreshed(Ok(Box::new(Refreshed {
            shown: at_one(&Target::Branch(entry(12))),
            ..Refreshed::default()
        }))),
        now,
    );
    assert!(
        rig.chat.ui.tick_interval().is_some(),
        "the move lit the breadcrumb: a clock is owed for its glow"
    );
    let mut written = Vec::new();
    while let Some(wait) = rig.chat.ui.tick_interval() {
        rig.now += wait;
        let now = rig.at();
        rig.chat.wake(Wake::Timer, now);
        written.push(rig.chat.frame(now.mono).is_some());
        assert!(written.len() < 1_000, "the glow never ends");
    }
    assert_eq!(
        written.last(),
        Some(&true),
        "the tick that ends the glow draws its last frame: {written:?}"
    );
    assert!(
        written.iter().filter(|drawn| **drawn).count() >= 2,
        "the glow is drawn lit and drawn out, not only out: {written:?}"
    );
}

#[test]
fn a_turn_starts_when_the_person_sent_it_not_at_the_last_tick_before_the_pause() {
    for motion in [Motion::Reduced, Motion::Full] {
        let mut rig = Rig::with_motion(motion);
        rig.typed("hello");
        rig.now += 10_000;
        rig.key(Key::plain(KeyCode::Enter));
        let prompts = rig.prompts();
        assert_eq!(prompts.len(), 1, "Enter sends the message: {prompts:?}");
        rig.core(&Event::RunStarted {
            how: RunStart::Prompt,
            engine: engine(),
        });
        rig.core(&Event::TurnStarted { turn: 1 });
        rig.now += 2_000;
        rig.core(&delta("Hi."));
        rig.core(&turn_ended(
            reported(120, 100),
            Verdict::NoFloor,
            answered(),
        ));
        rig.end(Stop::EndTurn);
        let text = rig.run_until_quiet();
        assert!(
            text.contains("done in 2s"),
            "{motion:?}: the turn took what it took, not the thought before it:\n{text}"
        );
    }
}

#[test]
fn the_opening_and_the_resume_card_of_a_session_read_one_engine_state_whichever_request_the_chat_sent_last()
 {
    for (sent_first, engine_holds_two) in [(false, true), (true, false)] {
        let mut rig = Rig::with_tree(Shown::default());
        if sent_first {
            drop(rig.send("x"));
            rig.end(Stop::EndTurn);
            drop(rig.prompts());
        }
        rig.list();
        rig.chat.listed(Ok(listing_of(&[2])));
        rig.key(Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        let [
            Action::Open {
                session: opened,
                engine_holds,
            },
        ] = actions.as_slice()
        else {
            panic!("Enter opens the card's session: {actions:?}");
        };
        assert_eq!(
            (opened.session(), *engine_holds),
            (session(2), engine_holds_two),
            "the action carries whether the engine still holds the opened session (nothing sent: it does; another's request sent: it does not), which the opening's header reads as it is"
        );
        let header = *engine_holds;
        rig.chat
            .opened(Ok((session(2), Replay::default(), Held::Empty)));
        let actions = rig.chat.actions();
        let [
            Action::Refresh {
                card: true,
                held: card,
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("the opened session's resume card is read: {actions:?}");
        };
        assert_eq!(
            (header, *card),
            (engine_holds_two, engine_holds_two),
            "sent first: {sent_first}: the header's warmth and the resume card's are one answer"
        );
    }
}

fn every_key() -> Vec<Key> {
    let codes = ('a'..='z').chain([' ']).map(KeyCode::Char).chain([
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::Tab,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
    ]);
    codes
        .flat_map(|code| {
            (0..8u8).map(move |bits| Key {
                code,
                mods: Mods {
                    shift: bits & 1 != 0,
                    ctrl: bits & 2 != 0,
                    alt: bits & 4 != 0,
                },
            })
        })
        .collect()
}

fn typed_behind_a_refusal(sequence: &[Key], held: bool) -> String {
    let mut rig = Rig::with_tree(two_turns(&Target::Switch(head("b1"))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    let refuse = |rig: &mut Rig| {
        rig.chat.move_done(Err(SessionError::Locked {
            session: session(1),
            holder: None,
        }));
        drop(rig.chat.actions());
    };
    if !held {
        refuse(&mut rig);
    }
    for key in sequence {
        rig.key(*key);
    }
    if held {
        refuse(&mut rig);
    }
    rig.draw()
}

#[test]
fn a_draft_replays_every_key_the_composer_binds_as_typing_it_would_and_none_it_does_not() {
    let around = |key: Key| -> Vec<Key> {
        let mut keys: Vec<Key> = "abc def".chars().map(Key::char).collect();
        keys.push(Key::ctrl('j'));
        keys.extend("ghi jkl".chars().map(Key::char));
        keys.push(key);
        keys.push(Key::char('X'));
        keys
    };
    let (mut bound, mut unbound) = (0, 0);
    for key in every_key() {
        if tongs_tui::key_use(key) == Some(tongs_tui::KeyUse::Sends) {
            bound += 1;
            let sent = around(key);
            let mut newline = sent.clone();
            newline.retain(|kept| *kept != key);
            let at = sent.len() - 2;
            newline.insert(at, Key::ctrl('j'));
            assert_eq!(
                typed_behind_a_refusal(&sent, true),
                typed_behind_a_refusal(&newline, false),
                "{key:?}: it would send, so a draft with text after it makes a new line there"
            );
        } else if tongs_tui::key_use(key).is_some() {
            bound += 1;
            let sequence = around(key);
            assert_eq!(
                typed_behind_a_refusal(&sequence, true),
                typed_behind_a_refusal(&sequence, false),
                "{key:?}: the composer binds it, so the draft holds what typing it gives"
            );
        } else if !(key.code == KeyCode::Char('t') && key.mods.ctrl) {
            unbound += 1;
            let mut without = around(key);
            without.retain(|kept| *kept != key);
            let with = around(key);
            assert_eq!(
                typed_behind_a_refusal(&with, true),
                typed_behind_a_refusal(&without, true),
                "{key:?}: the composer does not use it, so the draft leaves it out"
            );
        }
    }
    assert!(
        bound >= 25 && unbound >= 100,
        "the set holds the bindings and the keys outside them: {bound} bound, {unbound} not"
    );
}

fn glow_after_a_refresh_taking(refresh_ms: u64) -> u64 {
    let mut rig = Rig::with_tree_in(Motion::Full, two_turns(&Target::Branch(entry(12))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    drop(rig.chat.actions());
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(12),
        entry: entry(13),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    drop(rig.chat.actions());
    rig.now += refresh_ms;
    let now = rig.at();
    rig.chat.wake(
        Wake::Refreshed(Ok(Box::new(Refreshed {
            shown: at_one(&Target::Branch(entry(12))),
            ..Refreshed::default()
        }))),
        now,
    );
    let lit = rig.now;
    let mut wakes = 0;
    while let Some(wait) = rig.chat.ui.tick_interval() {
        rig.now += wait;
        let now = rig.at();
        rig.chat.wake(Wake::Timer, now);
        wakes += 1;
        assert!(wakes < 1_000, "the glow never ends");
    }
    rig.now - lit
}

#[test]
fn the_glow_after_a_slow_refresh_lasts_its_whole_length() {
    let quick = glow_after_a_refresh_taking(0);
    assert!(quick > 0, "a move lights the breadcrumb: {quick} ms");
    assert_eq!(
        glow_after_a_refresh_taking(2_000),
        quick,
        "a refresh of 2 s takes nothing off the glow that follows it"
    );
}

#[test]
fn a_key_typed_before_the_card_armed_is_not_a_decision_however_late_it_is_applied() {
    for clock_first in [true, false] {
        for (typed_after, decides) in [(ARMING_MS - 1, false), (ARMING_MS, true)] {
            let mut rig = Rig::new();
            rig.send("list the files");
            let mut answer = ask(&mut rig);
            let shown = rig.now;
            if clock_first {
                rig.tick(ARMING_MS + 100);
            } else {
                rig.now += ARMING_MS + 100;
            }
            rig.read(Msg::Key(Key::char('y')), shown + typed_after);
            assert_eq!(
                answer.try_recv().ok(),
                decides.then_some(Decision::AllowOnce),
                "typed {typed_after} ms after the card showed, applied {} ms after it, the clock's wake first is \
                 {clock_first}: a decision is {decides}",
                ARMING_MS + 100
            );
        }
    }
}

type MadeWake = (&'static str, fn() -> Wake);

#[test]
fn every_wake_moves_the_clock_to_its_instant_before_it_is_handled() {
    let wakes: [MadeWake; 10] = [
        ("a timer", || Wake::Timer),
        ("a signal", || Wake::Signal(Exit::Terminated)),
        ("an event of the session", || {
            Wake::Core(Event::TurnStarted { turn: 1 })
        }),
        ("the approver's question", || {
            let (reply, _answer) = oneshot::channel();
            Wake::Ask(Ask { reply })
        }),
        ("a run's end", || Wake::Run(Finish::Dropped)),
        ("a move's return", || Wake::Move(Finish::Returned(Ok(())))),
        ("a move's drop", || Wake::Move(Finish::Dropped)),
        ("a refresh", || {
            Wake::Refreshed(Err(SessionError::Locked {
                session: session(1),
                holder: None,
            }))
        }),
        ("the list", || {
            Wake::Listed(Err(SessionError::Locked {
                session: session(1),
                holder: None,
            }))
        }),
        ("an opening", || {
            Wake::Opened(Err(SessionError::Locked {
                session: session(1),
                holder: None,
            }))
        }),
    ];
    for (what, wake) in wakes {
        let mut rig = Rig::with_tree(Shown::default());
        rig.now += 5_000;
        let now = rig.at();
        rig.chat.wake(wake(), now);
        assert_eq!(
            rig.chat.last, now.mono,
            "{what}: the clock reads the instant the loop took it at"
        );
    }
}

#[test]
fn an_opening_refused_because_this_process_still_holds_the_session_says_so_and_gives_the_draft_back()
 {
    let mut rig = Rig::with_tree(Shown::default());
    rig.opening_two();
    rig.typed("for two");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat.opened(Err(SessionError::HeldHere {
        session: session(2),
    }));
    let actions = rig.chat.actions();
    assert!(
        !acts(&actions),
        "the message was typed for the session that did not open: {actions:?}"
    );
    let text = rig.draw();
    assert!(
        text.contains("is still held by this process")
            && text.contains("(held_here)")
            && text.contains("› for two"),
        "the refusal names this process as the holder, the chat stays where it was and the text is back in the composer:\n{text}"
    );
}

fn command(rig: &mut Rig, line: &str) {
    rig.keyed(line);
    rig.key(Key::plain(KeyCode::Enter));
}

#[test]
fn the_budget_in_config_is_the_one_of_the_open_session() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.chat.budget = Some("budget 4096 (medium, saved)".to_owned());
    let config = |rig: &mut Rig| {
        command(rig, "/config");
        rig.draw()
    };
    assert!(config(&mut rig).contains("budget 4096"));
    command(&mut rig, "/new");
    rig.chat.actions();
    rig.chat.made(Ok((session(2), Replay::default())));
    let text = config(&mut rig);
    let after = text.rsplit("new session").next().unwrap_or_default();
    assert!(
        !after.contains("budget 4096"),
        "a session that is asked for no budget names none:\n{after}"
    );
}

#[test]
fn new_asks_the_runtime_for_a_session_and_draws_it_as_a_fresh_opening_with_no_card() {
    let mut rig = Rig::with_tree(Shown::default());
    command(&mut rig, "/new");
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::New]),
        "/new asks for a new session, and nothing else: {actions:?}"
    );
    assert!(
        !rig.draw().contains("new session ·"),
        "the row that says a session began waits until one is made"
    );
    rig.chat.made(Ok((session(2), Replay::default())));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Refresh { card: false, .. }]),
        "the new session's tree is read, and no resume card is asked for (nothing was restored): {actions:?}"
    );
    assert_eq!(
        rig.chat.current,
        Some(session(2)),
        "the chat is on the new session"
    );
    let text = rig.draw();
    assert!(
        text.contains("fake"),
        "the opening is drawn again, as one chosen in the list is:\n{text}"
    );
    assert!(
        text.contains("new session · the old one stays in /sessions"),
        "and one dim row says the old session is kept, now that the new one exists:\n{text}"
    );
}

#[test]
fn new_while_a_turn_runs_is_refused_by_name_and_asks_nothing_not_even_the_bell() {
    let mut rig = Rig::with_tree(Shown::default());
    drop(rig.send("x"));
    command(&mut rig, "/new");
    let actions = rig.chat.actions();
    assert!(
        actions.is_empty(),
        "no session is asked for beside a running turn, and the key's bell is not rung for a command: {actions:?}"
    );
    let text = rig.draw();
    assert!(
        text.contains("refused: /new needs no turn running"),
        "the refusal is named on the screen:\n{text}"
    );
}

#[test]
fn new_waits_for_the_tree_read_that_is_out_as_a_session_chosen_in_the_list_does() {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    drop(rig.chat.actions());
    command(&mut rig, "/new");
    assert!(
        rig.chat.actions().is_empty(),
        "the read of this session's tree is out: the new session waits for it"
    );
    rig.chat.refreshed(Ok(Refreshed::default()));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::New]),
        "and is asked for once it lands: {actions:?}"
    );
}

#[test]
fn sessions_is_ctrl_o() {
    let mut by_key = Rig::with_tree(Shown::default());
    let mut by_command = Rig::with_tree(Shown::default());
    let asked = by_key.list();
    command(&mut by_command, "/sessions");
    let actions = by_command.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::List { current, sent }] if (*current, *sent) == asked),
        "/sessions reads the list as ctrl+o does: {actions:?} against {asked:?}"
    );
}

#[test]
fn a_command_typed_while_a_session_opens_is_never_run_when_it_does_and_stays_for_the_person() {
    for by_new in [false, true] {
        let mut rig = Rig::with_tree(Shown::default());
        if by_new {
            command(&mut rig, "/new");
            assert!(matches!(rig.chat.actions().as_slice(), [Action::New]));
        } else {
            rig.opening_two();
            drop(rig.chat.actions());
        }
        command(&mut rig, "/quit");
        assert_eq!(
            rig.chat.ending(),
            None,
            "the Enter pressed before the screen showed the opening does not quit"
        );
        if by_new {
            rig.chat.made(Ok((session(2), Replay::default())));
        } else {
            rig.chat
                .opened(Ok((session(2), Replay::default(), Held::Empty)));
        }
        assert_eq!(
            rig.chat.ending(),
            None,
            "released onto the opened session, a held Enter runs no command (by /new: {by_new})"
        );
        let text = rig.draw();
        assert!(
            text.contains("/quit"),
            "the line is in the composer, to be run by pressing Enter on the screen the person sees (by /new: {by_new}):\n{text}"
        );
        rig.key(Key::plain(KeyCode::Enter));
        assert_eq!(
            rig.chat.ending(),
            Some(Exit::Ok),
            "and that Enter quits (by /new: {by_new})"
        );
    }
}

#[test]
fn a_held_message_still_goes_to_the_session_that_opens_and_only_a_command_is_kept_back() {
    let mut rig = Rig::with_tree(Shown::default());
    command(&mut rig, "/new");
    drop(rig.chat.actions());
    command(&mut rig, "hello there");
    rig.chat.made(Ok((session(2), Replay::default())));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Refresh { .. }, Action::Prompt { text, .. }] if text == "hello there"),
        "a held message is sent to the new session as it always was: {actions:?}"
    );
}

#[test]
fn a_new_session_that_cannot_be_made_is_refused_and_what_was_typed_comes_back_as_a_draft() {
    let mut rig = Rig::with_tree(Shown::default());
    command(&mut rig, "/new");
    drop(rig.chat.actions());
    command(&mut rig, "/quit");
    rig.chat.made(Err(tongs_core::events::Refusal::of(
        &"project_file_unreadable: AGENTS.md is a directory — fix it and send /new again",
    )));
    assert_eq!(rig.chat.ending(), None, "the held command did not run");
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Bytes(bell)] if bell.bytes() == b"\x07"),
        "nothing more is asked but the one bell: the session open stays as it is: {actions:?}"
    );
    let text = rig.draw();
    assert!(
        text.contains(
            "AGENTS.md is a directory — fix it and send /new again (project_file_unreadable)"
        ) && !text.contains("refused:")
            && text.contains("/quit"),
        "the refusal is on the screen and the typed line is back in the composer:\n{text}"
    );
    assert!(
        !text.contains("new session ·"),
        "and no row says a session began that did not:\n{text}"
    );
}

#[test]
fn model_lists_the_config_s_engines_the_chat_was_told_of() {
    let mut rig = Rig::with_tree(Shown::default());
    rig.chat
        .engines(["fast", "local"].map(Engine::named).to_vec(), None);
    command(&mut rig, "/model");
    let text = rig.draw();
    assert!(
        text.contains("model m · engine fake")
            && ["fast", "local"].iter().all(|name| listed(&text, name)),
        "the model and engine of the header, and the engines of the config, as a menu:\n{text}"
    );
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        rig.chat.actions().is_empty(),
        "/model asks the runtime for nothing"
    );
    let text = rig.draw();
    assert!(
        !text.contains("engine fake"),
        "a menu closed with Esc leaves nothing on the screen or in the transcript:\n{text}"
    );
}

fn listed(text: &str, name: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start_matches([' ', '▸']).split("  ").next() == Some(name))
}

fn rig_with_an_unreadable_tree() -> Rig {
    let mut rig = Rig::with_motion(Motion::Reduced);
    rig.chat.open(opening(Began::New));
    drop(rig.chat.actions());
    rig.chat.refreshed(Err(SessionError::Locked {
        session: session(1),
        holder: None,
    }));
    rig
}

#[test]
fn an_unreadable_tree_is_the_reason_row_for_ctrl_t_and_for_slash_tree_and_opens_no_overlay() {
    let mut by_key = rig_with_an_unreadable_tree();
    by_key.key(Key::ctrl('t'));
    let keyed = by_key.draw();
    let mut by_command = rig_with_an_unreadable_tree();
    command(&mut by_command, "/tree");
    let commanded = by_command.draw();
    for (how, rig, text) in [
        ("ctrl+t", &by_key, &keyed),
        ("/tree", &by_command, &commanded),
    ] {
        assert!(
            !rig.chat.ui.state().tree_open(),
            "{how} opens no overlay that would never fill:\n{text}"
        );
        assert!(
            text.matches("locked").count() >= 2,
            "{how} shows why there is no tree (the read's own refusal, shown again):\n{text}"
        );
    }
    assert_eq!(
        keyed.matches("refused: ").count(),
        commanded.matches("refused: ").count(),
        "the command and the key end at the same rows: one decision serves both"
    );
}

#[test]
fn slash_tree_opens_the_overlay_when_the_tree_is_read_as_ctrl_t_does() {
    let mut by_key = Rig::with_tree(Shown::default());
    by_key.key(Key::ctrl('t'));
    let mut by_command = Rig::with_tree(Shown::default());
    command(&mut by_command, "/tree");
    assert!(
        by_key.chat.ui.state().tree_open() && by_command.chat.ui.state().tree_open(),
        "both open the tree"
    );
    assert_eq!(
        by_key.chat.ui.tree_selection(),
        by_command.chat.ui.tree_selection(),
        "at the same node"
    );
}

#[test]
fn a_command_kept_back_sends_nothing_that_was_held_after_it() {
    let mut rig = Rig::with_tree(Shown::default());
    command(&mut rig, "/new");
    drop(rig.chat.actions());
    command(&mut rig, "/quit");
    command(&mut rig, "hello");
    rig.chat.made(Ok((session(2), Replay::default())));
    let actions = rig.chat.actions();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Prompt { .. })),
        "nothing typed behind the kept-back command is sent: {actions:?}"
    );
    assert_eq!(rig.chat.ending(), None, "and the command did not run");
    let text = rig.draw();
    assert!(
        text.contains("/quit") && text.contains("hello"),
        "both lines are in the composer, to be read before anything is sent:\n{text}"
    );
}

#[test]
fn a_message_held_before_a_command_is_sent_and_the_command_stays_for_the_person() {
    let mut rig = Rig::with_tree(Shown::default());
    command(&mut rig, "/new");
    drop(rig.chat.actions());
    command(&mut rig, "hello");
    command(&mut rig, "/quit");
    rig.chat.made(Ok((session(2), Replay::default())));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Refresh { .. }, Action::Prompt { text, .. }, Action::Bytes(bell)] if text == "hello" && bell.bytes() == b"\x07"),
        "the message is sent to the new session, and the command's vanished Enter rings once: {actions:?}"
    );
    assert_eq!(rig.chat.ending(), None, "the command did not run");
    let text = rig.draw();
    assert!(
        text.contains("/quit"),
        "the command is in the composer:\n{text}"
    );
}

#[test]
fn a_command_kept_back_is_followed_by_what_the_draft_does_with_what_comes_after() {
    let mut rig = Rig::with_tree(Shown::default());
    command(&mut rig, "/new");
    drop(rig.chat.actions());
    command(&mut rig, "/quit");
    command(&mut rig, "one");
    command(&mut rig, "two");
    rig.chat.made(Ok((session(2), Replay::default())));
    assert!(
        !rig.chat
            .actions()
            .iter()
            .any(|action| matches!(action, Action::Prompt { .. })),
        "nothing is sent"
    );
    let text = rig.draw();
    for word in ["/quit", "one", "two"] {
        assert!(text.contains(word), "{word:?} is in the composer:\n{text}");
    }
}

#[test]
fn a_typed_escaped_line_held_while_a_session_opens_stays_as_typed_in_the_draft() {
    let mut rig = Rig::with_tree(Shown::default());
    command(&mut rig, "/new");
    drop(rig.chat.actions());
    rig.keyed("//new");
    rig.chat.made(Err(tongs_core::events::Refusal::of(
        &"project_file_unreadable: AGENTS.md is a directory — fix it and send /new again",
    )));
    let text = rig.draw();
    assert!(
        text.contains("//new"),
        "a draft is text the person typed: the escape is still there to be read:\n{text}"
    );
}

#[test]
fn model_names_the_engine_of_the_config_the_chat_is_on_and_says_nothing_for_a_chat_without_one() {
    let mut named = Rig::with_tree(Shown::default());
    named.chat.engines(
        ["fast", "local"].map(Engine::named).to_vec(),
        Some("local".to_owned()),
    );
    command(&mut named, "/model");
    let text = named.draw();
    assert!(
        text.contains("  ▸ local  m  in use")
            && !text.contains("engine fake")
            && ["fast", "local"].iter().all(|name| listed(&text, name)),
        "the engine of the file the chat started on, with the model it serves:\n{text}"
    );
    let mut bare = Rig::with_tree(Shown::default());
    bare.chat
        .engines(["fast", "local"].map(Engine::named).to_vec(), None);
    command(&mut bare, "/model");
    let text = bare.draw();
    assert!(
        text.contains("model m · engine fake")
            && ["fast", "local"].iter().all(|name| listed(&text, name))
            && !text.contains("in use"),
        "a chat started with an address alone names no engine of the file:\n{text}"
    );
}

mod compacting;
mod jobs;
mod queued;

mod composing;
mod todo;

mod editing {
    use super::*;
    use crate::chat::editor::{CommandLine, Editor, Outcome, Passed, Unusable, Variable, Word};

    fn rig() -> Rig {
        let mut rig = Rig::new();
        let line = CommandLine::split("ed -x")
            .expect("readable")
            .expect("a word");
        rig.chat.editor(Editor::Set(Variable::Editor, line));
        rig
    }

    fn edit(rig: &mut Rig) -> Option<(String, Vec<u8>)> {
        rig.chat
            .actions()
            .into_iter()
            .find_map(|action| match action {
                Action::Edit { given, erase, .. } => Some((given, erase)),
                Action::Prompt { .. }
                | Action::Shell { .. }
                | Action::Connect { .. }
                | Action::Resume { .. }
                | Action::Compact { .. }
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
                | Action::Remember { .. }
                | Action::Tell(_)
                | Action::Jobs(_)
                | Action::Bytes(_) => None,
            })
    }

    fn back(rig: &mut Rig, outcome: Outcome) {
        let now = rig.at();
        rig.chat.wake(
            Wake::Edited {
                outcome,
                size: None,
            },
            now,
        );
    }

    #[test]
    fn ctrl_g_lends_the_terminal_with_the_composer_text_and_the_region_taken_off_the_screen() {
        let mut rig = rig();
        rig.keyed("my draft");
        rig.draw();
        rig.key(Key::ctrl('g'));
        let (given, erase) = edit(&mut rig).expect("the editor is asked for");
        assert_eq!(
            given, "my draft",
            "the file's text is what the composer held"
        );
        assert!(
            erase.windows(3).any(|window| window == b"\x1b[J"),
            "the live region is erased: {erase:?}"
        );
        assert!(
            erase.ends_with(b"\x1b[?25h"),
            "and the cursor shown: {erase:?}"
        );
    }

    #[test]
    fn while_the_editor_has_the_terminal_nothing_is_drawn_no_clock_is_asked_for_and_a_quit_waits() {
        let mut rig = rig();
        rig.keyed("draft");
        rig.draw();
        rig.key(Key::ctrl('g'));
        edit(&mut rig);
        rig.core(&Event::TurnStarted { turn: 1 });
        rig.now += 10_000;
        assert_eq!(
            rig.chat.frame(Mono(rig.now)),
            None,
            "no frame is drawn over the editor"
        );
        assert_eq!(rig.chat.wait(Mono(rig.now)), None, "no tick is asked for");
        rig.signal(Exit::Interrupted);
        assert_eq!(
            rig.chat.ending(),
            None,
            "an interrupt is the editor's: the terminal sent it to the editor too"
        );
        assert!(
            rig.chat.actions().is_empty(),
            "an interrupt is told to no one: the editor got it from the terminal"
        );
        rig.signal(Exit::Terminated);
        assert_eq!(
            rig.chat.ending(),
            None,
            "any other signal waits for the editor to end"
        );
        assert!(
            matches!(
                rig.chat.actions().as_slice(),
                [Action::Tell(Word::Pass(Passed::Terminate))]
            ),
            "and is passed on to the editor, so that it does end"
        );
        back(&mut rig, Outcome::Unchanged);
        assert_eq!(
            rig.chat.ending(),
            Some(Exit::Terminated),
            "and ends the chat once the editor has: the interrupt was dropped, the termination kept"
        );
    }

    #[test]
    fn an_interrupt_while_the_editor_runs_ends_nothing_when_it_returns() {
        let mut rig = rig();
        rig.key(Key::ctrl('g'));
        edit(&mut rig);
        rig.signal(Exit::Interrupted);
        back(&mut rig, Outcome::Unchanged);
        assert_eq!(rig.chat.ending(), None);
    }

    #[test]
    fn the_outcomes_put_the_text_back_or_say_why_by_name_and_the_composer_never_loses_text() {
        for (outcome, words) in [
            (Outcome::Replaced("new text".to_owned()), vec!["new text"]),
            (Outcome::Unchanged, vec!["old text"]),
            (Outcome::Empty, vec!["old text", "edit_empty"]),
            (
                Outcome::TooLarge { bytes: 2_000_000 },
                vec!["old text", "edit_too_large"],
            ),
            (Outcome::NotText, vec!["old text", "edit_not_text"]),
            (
                Outcome::Failed {
                    program: "ed".to_owned(),
                    status: 3,
                },
                vec!["old text", "editor_failed", "status 3"],
            ),
            (
                Outcome::Killed {
                    program: "ed".to_owned(),
                    signal: Some(9),
                },
                vec!["old text", "editor_killed", "signal 9"],
            ),
            (
                Outcome::NotStarted {
                    program: "ed".to_owned(),
                    reason: "No such file or directory".to_owned(),
                    missing: true,
                },
                vec!["old text", "editor_not_started", "installed"],
            ),
            (
                Outcome::File {
                    what: "making the folder",
                    reason: "denied".to_owned(),
                },
                vec!["old text", "edit_file", "denied"],
            ),
        ] {
            let mut rig = rig();
            rig.keyed("old text");
            rig.key(Key::ctrl('g'));
            edit(&mut rig).expect("asked");
            back(&mut rig, outcome.clone());
            let text = rig.draw();
            for word in words {
                assert!(
                    text.contains(word),
                    "{outcome:?}: {word:?} on screen:\n{text}"
                );
            }
            assert!(
                !rig.chat
                    .actions()
                    .iter()
                    .any(|action| matches!(action, Action::Prompt { .. })),
                "{outcome:?}: nothing is sent"
            );
        }
    }

    #[test]
    fn with_no_editor_or_one_that_cannot_be_read_the_key_says_so_by_name_and_hands_nothing_over() {
        for (editor, word, said) in [
            (
                Editor::Unset,
                "no_editor",
                "no editor to open: neither VISUAL nor EDITOR is set",
            ),
            (
                Editor::Unusable(Variable::Visual, Unusable::NotText),
                "editor_unusable",
                "VISUAL cannot be read as a command: its value is not text",
            ),
        ] {
            let mut rig = Rig::new();
            rig.chat.editor(editor);
            rig.keyed("kept");
            rig.key(Key::ctrl('g'));
            assert_eq!(
                edit(&mut rig),
                None,
                "{word}: the terminal is not handed over"
            );
            let text = rig.draw();
            // RE-PIN(2026-12-16): the row was `refused: no_editor: neither VISUAL nor EDITOR is set — …`: an id led
            // it and nothing was refused. FAIL-first: red against that row (it holds `refused: no_editor`).
            assert!(
                text.contains(said)
                    && text.contains(&format!("({word})"))
                    && !text.contains("refused:"),
                "{word} is said in words and named last:\n{text}"
            );
            assert!(
                text.contains("kept"),
                "{word}: the composer keeps its text:\n{text}"
            );
            rig.keyed("!");
            assert!(
                rig.draw().contains("kept!"),
                "{word}: and the keys are still the composer's"
            );
        }
    }

    #[test]
    fn an_approval_that_arrives_while_the_editor_is_out_is_armed_only_from_the_return_in_both_orders()
     {
        for question_first in [true, false] {
            let mut rig = rig();
            rig.send("run it");
            rig.key(Key::ctrl('g'));
            edit(&mut rig).expect("asked");
            let (reply, mut answer) = oneshot::channel();
            if question_first {
                rig.chat.ask(Ask { reply });
                rig.core(&planned("c1", "ls"));
                rig.core(&asked("c1", "ls"));
            } else {
                rig.core(&planned("c1", "ls"));
                rig.core(&asked("c1", "ls"));
                rig.chat.ask(Ask { reply });
            }
            rig.now += 5 * ARMING_MS;
            let returned = rig.now;
            back(&mut rig, Outcome::Unchanged);
            rig.read(Msg::Key(Key::char('y')), returned);
            assert!(
                answer.try_recv().is_err(),
                "question first {question_first}: the key read at the return decides nothing"
            );
            rig.now = returned + ARMING_MS;
            rig.chat.clock(Mono(rig.now));
            rig.read(Msg::Key(Key::char('y')), returned + ARMING_MS);
            assert_eq!(
                answer.try_recv().ok(),
                Some(Decision::AllowOnce),
                "question first {question_first}: armed ARMING_MS after the return"
            );
        }
    }

    #[test]
    fn a_wake_of_the_editors_return_moves_the_clock_to_its_instant() {
        let mut rig = rig();
        rig.now += 5_000;
        let now = rig.at();
        rig.chat.wake(
            Wake::Edited {
                outcome: Outcome::Unchanged,
                size: None,
            },
            now,
        );
        assert_eq!(
            rig.chat.last, now.mono,
            "the clock reads the instant the loop took the wake at"
        );
    }

    #[test]
    fn ctrl_g_held_back_while_a_session_opens_is_dropped_by_name_of_the_bell_and_never_opens_an_editor()
     {
        let mut rig = Rig::with_tree(Shown::default());
        rig.chat.editor(Editor::Set(
            Variable::Editor,
            CommandLine::split("ed").expect("readable").expect("a word"),
        ));
        rig.keyed("/new");
        rig.key(Key::plain(KeyCode::Enter));
        drop(rig.chat.actions());
        rig.key(Key::ctrl('g'));
        rig.chat.made(Ok((session(2), Replay::default())));
        assert_eq!(
            edit(&mut rig),
            None,
            "a ctrl+g typed behind a session's opening opens no editor"
        );
    }

    fn list_lands_over_a_card(with_editor: bool) -> (Rig, Vec<Action>) {
        let mut rig = Rig::with_tree(Shown::default());
        if with_editor {
            rig.chat.editor(Editor::Set(
                Variable::Editor,
                CommandLine::split("ed").expect("readable").expect("a word"),
            ));
        }
        rig.list();
        if with_editor {
            rig.key(Key::ctrl('g'));
            assert!(
                edit(&mut rig).is_some(),
                "the ctrl+g the list let through opens the editor"
            );
        }
        rig.core(&Event::RunStarted {
            how: RunStart::Prompt,
            engine: engine(),
        });
        rig.core(&Event::TurnStarted { turn: 1 });
        let (reply, _answer) = oneshot::channel();
        rig.chat.ask(Ask { reply });
        rig.core(&planned("c1", "ls"));
        rig.core(&asked("c1", "ls"));
        drop(rig.chat.actions());
        rig.chat.listed(Ok(listing_of(&[3, 2])));
        let actions = rig.chat.actions();
        (rig, actions)
    }

    #[test]
    fn a_list_that_lands_over_an_approval_card_while_the_editor_is_out_asks_nothing_of_the_terminal()
     {
        let (_, ours) = list_lands_over_a_card(false);
        assert!(
            rang(&ours),
            "premise: a list that lands over a card rings the bell: {ours:?}"
        );
        let (mut rig, lent) = list_lands_over_a_card(true);
        assert!(
            !lent.iter().any(|action| matches!(action, Action::Bytes(_))),
            "the bell is dropped while the editor has the terminal: {lent:?}"
        );
        assert_eq!(rig.chat.frame(Mono(rig.now)), None, "and no frame either");
        back(&mut rig, Outcome::Unchanged);
        assert_eq!(rig.chat.ending(), None, "the chat goes on after the return");
    }

    #[test]
    fn every_byte_the_chat_asks_the_terminal_to_write_is_made_by_the_one_place_that_refuses_while_the_editor_has_it()
     {
        use super::super::lending::{Lending, Told};
        assert!(
            Lending::Ours.write(b"\x07".to_vec()).is_some(),
            "the chat's own terminal takes a write"
        );
        assert!(
            Lending::Lent(Told::Nothing)
                .write(b"\x07".to_vec())
                .is_none()
                && Lending::Lent(Told::Passed)
                    .write(b"\x1b]52;c;\x07".to_vec())
                    .is_none(),
            "a lent terminal takes none, a copy included, whatever the editor was told"
        );
    }

    #[test]
    fn a_copy_is_written_while_the_chat_has_the_terminal_and_the_key_for_it_is_the_editors_while_it_does_not()
     {
        let mut rig = rig();
        rig.send("hello");
        rig.core(&delta("an answer"));
        rig.key(Key::ctrl('y'));
        let copied: Vec<Action> = rig.chat.actions();
        assert!(
            copied.iter().any(
                |action| matches!(action, Action::Bytes(bytes) if bytes.bytes().starts_with(b"\x1b]52;"))
            ),
            "premise: ctrl+y writes the answer as a clipboard sequence: {copied:?}"
        );
        rig.key(Key::ctrl('g'));
        edit(&mut rig).expect("asked");
        rig.key(Key::ctrl('y'));
        assert!(
            rig.chat
                .actions()
                .iter()
                .all(|action| !matches!(action, Action::Bytes(_))),
            "a ctrl+y read while the editor has the terminal is not the chat's: nothing is written"
        );
    }

    #[test]
    fn the_first_signal_that_ends_the_chat_is_passed_on_to_the_editor_and_the_second_kills_it_whatever_they_are()
     {
        for (first, passed) in [
            (Exit::Terminated, Passed::Terminate),
            (Exit::HungUp, Passed::HangUp),
            (Exit::Quit, Passed::Quit),
        ] {
            for second in [Exit::Terminated, Exit::HungUp, Exit::Quit] {
                let mut rig = rig();
                rig.key(Key::ctrl('g'));
                edit(&mut rig).expect("asked");
                rig.signal(first);
                let told = rig.chat.actions();
                assert!(
                    matches!(told.as_slice(), [Action::Tell(Word::Pass(got))] if *got == passed),
                    "{first:?}: passed on as itself: {told:?}"
                );
                rig.signal(second);
                let told = rig.chat.actions();
                assert!(
                    matches!(told.as_slice(), [Action::Tell(Word::Kill)]),
                    "{first:?} then {second:?}: the editor that did not end by the first is killed by the second: {told:?}"
                );
                rig.signal(second);
                assert!(
                    matches!(rig.chat.actions().as_slice(), [Action::Tell(Word::Kill)]),
                    "a third is a kill again, and the chat has not ended: {:?}",
                    rig.chat.ending()
                );
                assert_eq!(rig.chat.ending(), None, "the chat waits for the editor");
                back(
                    &mut rig,
                    Outcome::Killed {
                        program: "ed".to_owned(),
                        signal: Some(9),
                    },
                );
                assert_eq!(
                    rig.chat.ending(),
                    Some(first),
                    "{first:?}: it ends once, with the first reason, when the editor has ended"
                );
            }
        }
    }

    #[test]
    fn an_interrupt_between_two_ending_signals_neither_counts_as_the_second_nor_is_passed_on() {
        let mut rig = rig();
        rig.key(Key::ctrl('g'));
        edit(&mut rig).expect("asked");
        rig.signal(Exit::Terminated);
        drop(rig.chat.actions());
        rig.signal(Exit::Interrupted);
        assert!(
            rig.chat.actions().is_empty(),
            "an interrupt is the editor's"
        );
        rig.signal(Exit::HungUp);
        assert!(
            matches!(rig.chat.actions().as_slice(), [Action::Tell(Word::Kill)]),
            "the second signal that ends the chat kills"
        );
    }

    #[test]
    fn a_signal_with_the_editor_not_out_tells_no_one() {
        let mut rig = rig();
        rig.signal(Exit::Terminated);
        assert!(
            rig.chat.actions().is_empty(),
            "a chat with its own terminal ends by itself"
        );
        assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
    }
}

mod held {
    use super::*;

    fn replayed(held: impl FnOnce(&mut Rig)) -> (Rig, Vec<Action>) {
        let mut rig = Rig::with_tree(Shown::default());
        command(&mut rig, "/new");
        drop(rig.chat.actions());
        held(&mut rig);
        rig.chat.made(Ok((session(2), Replay::default())));
        let actions = rig.chat.actions();
        (rig, actions)
    }

    fn started(actions: &[Action]) -> Option<&CancellationToken> {
        actions.iter().find_map(|action| match action {
            Action::Prompt { cancel, .. } => Some(cancel),
            Action::Resume { .. }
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
            | Action::Remember { .. }
            | Action::Edit { .. }
            | Action::Tell(_)
            | Action::Jobs(_)
            | Action::Bytes(_) => None,
        })
    }

    fn bells(actions: &[Action]) -> usize {
        actions
            .iter()
            .filter(|action| matches!(action, Action::Bytes(bytes) if bytes.bytes() == b"\x07"))
            .count()
    }

    #[test]
    fn an_interrupt_held_stops_the_turn_a_held_message_started_before_or_after_a_kept_back_command()
    {
        for (order, esc_first) in [
            ("Esc before the command", true),
            ("Esc after the command", false),
        ] {
            let (rig, actions) = replayed(|rig| {
                command(rig, "hello");
                if esc_first {
                    rig.key(Key::plain(KeyCode::Esc));
                }
                command(rig, "/quit");
                if !esc_first {
                    rig.key(Key::plain(KeyCode::Esc));
                }
            });
            let cancel = started(&actions)
                .unwrap_or_else(|| panic!("{order}: the message is sent: {actions:?}"));
            assert!(
                cancel.is_cancelled(),
                "{order}: the held Esc stops the turn the message started"
            );
            assert_eq!(rig.chat.ending(), None, "{order}: the command did not run");
            assert_eq!(
                bells(&actions),
                1,
                "{order}: the kept-back Enter rings once"
            );
        }
    }

    #[test]
    fn with_nothing_to_interrupt_a_held_ctrl_c_or_esc_after_a_kept_back_command_is_dropped_and_the_draft_stays()
     {
        for key in [Key::ctrl('c'), Key::plain(KeyCode::Esc)] {
            let (mut rig, actions) = replayed(|rig| {
                command(rig, "/quit");
                rig.key(key);
            });
            assert!(
                started(&actions).is_none(),
                "{key:?}: nothing is sent: {actions:?}"
            );
            assert_eq!(rig.chat.ending(), None, "{key:?}: nothing quits");
            let text = rig.draw();
            assert!(
                text.contains("› /quit"),
                "{key:?}: the draft keeps its line:\n{text}"
            );
        }
    }

    #[test]
    fn an_enter_that_goes_nowhere_rings_the_bell_once_however_many_go() {
        let (rig, actions) = replayed(|rig| {
            command(rig, "/quit");
            rig.key(Key::plain(KeyCode::Enter));
            rig.key(Key::plain(KeyCode::Enter));
        });
        assert_eq!(bells(&actions), 1, "once, not per Enter: {actions:?}");
        drop(rig);
        let (_, none) = replayed(|rig| {
            rig.keyed("a");
            rig.key(Key::plain(KeyCode::Enter));
            rig.keyed("b");
        });
        assert_eq!(
            bells(&none),
            0,
            "an Enter with text after it is a new line, and rings nothing: {none:?}"
        );
    }

    #[test]
    fn a_held_ctrl_g_opens_no_editor_and_rings_the_bell_once() {
        let (_, actions) = replayed(|rig| {
            rig.keyed("draft");
            rig.key(Key::ctrl('g'));
            rig.key(Key::ctrl('g'));
        });
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Edit { .. })),
            "no editor from a key typed before the screen was seen: {actions:?}"
        );
        assert_eq!(
            bells(&actions),
            1,
            "it was dropped with a sign, once: {actions:?}"
        );
    }

    #[test]
    fn a_ctrl_g_held_behind_a_kept_back_command_rings_the_bell_once_as_a_released_one_does() {
        for (what, keys) in [
            (
                "a command, an Enter that is a new line, then ctrl+g",
                &["/quit", "\r", "more", "\x07"][..],
            ),
            (
                "a command, an Enter that goes nowhere, then ctrl+g",
                &["/quit", "\r", "\r", "\x07"][..],
            ),
        ] {
            let (_, actions) = replayed(|rig| {
                for key in keys {
                    match *key {
                        "\r" => rig.key(Key::plain(KeyCode::Enter)),
                        "\x07" => rig.key(Key::ctrl('g')),
                        text => rig.keyed(text),
                    }
                }
            });
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, Action::Edit { .. })),
                "{what}: no editor: {actions:?}"
            );
            assert_eq!(bells(&actions), 1, "{what}: one bell: {actions:?}");
        }
    }

    #[test]
    fn a_key_held_for_the_list_keeps_the_instant_it_was_read() {
        use super::super::job::{ForList, List, Typed};
        let down = Key::plain(KeyCode::Down);
        let end = Key::plain(KeyCode::End);
        let (list, keyed) = List::Asked(Vec::new()).key(ForList::Browses(down), Mono(40));
        let (list, _) = list.key(ForList::Browses(end), Mono(75));
        assert_eq!(
            keyed,
            super::super::job::Keyed::Held,
            "a key that moves waits"
        );
        let stamped = |key, at| Typed {
            message: Msg::Key(key),
            at: Mono(at),
        };
        assert_eq!(
            list,
            List::Asked(vec![stamped(down, 40), stamped(end, 75)]),
            "each is kept with its own instant, in order"
        );
    }

    #[test]
    fn a_quit_waits_behind_a_held_up_because_up_may_recall_text_and_not_behind_left() {
        for (key, waits) in [
            (Key::plain(KeyCode::Up), true),
            (Key::plain(KeyCode::Left), false),
        ] {
            let mut rig = Rig::with_tree(Shown::default());
            rig.opening_two();
            rig.key(key);
            rig.key(Key::ctrl('d'));
            assert_eq!(
                rig.chat.ending(),
                if waits { None } else { Some(Exit::Ok) },
                "{key:?}: ctrl+d waits behind a key that may change the text: {waits}"
            );
        }
    }
}

mod notices {
    use super::*;
    use tongs_tui::Notify;

    #[derive(Clone, Copy, Debug)]
    enum Focus {
        Unreported,
        Lost,
        Regained,
    }

    #[derive(Clone, Copy, Debug)]
    enum Event2 {
        TurnEnd,
        Card,
    }

    fn frame_after(motion: Motion, notify: Notify, focus: Focus, event: Event2) -> Vec<u8> {
        let mut rig = Rig::with_motion(motion);
        rig.chat.notify(notify);
        match focus {
            Focus::Unreported => {}
            Focus::Lost => rig.read(Msg::Focus { focused: false }, rig.now),
            Focus::Regained => {
                rig.read(Msg::Focus { focused: false }, rig.now);
                rig.read(Msg::Focus { focused: true }, rig.now);
            }
        }
        rig.send("go");
        drop(rig.draw());
        match event {
            Event2::TurnEnd => {
                rig.core(&delta("done"));
                rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
                rig.end(Stop::EndTurn);
            }
            Event2::Card => drop(ask(&mut rig)),
        }
        rig.now += FRAME_MS + 1;
        rig.chat.clock(Mono(rig.now));
        rig.chat.frame(Mono(rig.now)).unwrap_or_default()
    }

    fn written(notify: Notify, event: Event2) -> Vec<u8> {
        match (notify, event) {
            (Notify::Off, Event2::TurnEnd | Event2::Card) => Vec::new(),
            (Notify::Bell, Event2::TurnEnd | Event2::Card) => b"\x07".to_vec(),
            (Notify::Osc9, Event2::TurnEnd) => b"\x1b]9;tongs: turn ended\x07".to_vec(),
            (Notify::Osc9, Event2::Card) => b"\x1b]9;tongs: approval needed\x07".to_vec(),
        }
    }

    const fn rings(focus: Focus) -> bool {
        match focus {
            Focus::Lost => true,
            Focus::Unreported | Focus::Regained => false,
        }
    }

    fn count(bytes: &[u8], needle: &[u8]) -> usize {
        if needle.is_empty() {
            return 0;
        }
        bytes
            .windows(needle.len())
            .filter(|window| *window == needle)
            .count()
    }

    #[test]
    fn every_cell_of_focus_event_and_setting_writes_the_settings_bytes_once_or_nothing() {
        for motion in [Motion::Full, Motion::Reduced] {
            for notify in [Notify::Bell, Notify::Osc9, Notify::Off] {
                for focus in [Focus::Unreported, Focus::Lost, Focus::Regained] {
                    for event in [Event2::TurnEnd, Event2::Card] {
                        let bytes = frame_after(motion, notify, focus, event);
                        let wanted = if rings(focus) {
                            written(notify, event)
                        } else {
                            Vec::new()
                        };
                        let cell = format!("{motion:?} {notify:?} {focus:?} {event:?}");
                        if wanted.is_empty() {
                            assert_eq!(
                                count(&bytes, b"\x1b]9;"),
                                0,
                                "{cell}: a quiet cell writes no OSC 9: {bytes:?}"
                            );
                            assert_eq!(
                                count(&bytes, b"\x07"),
                                0,
                                "{cell}: a quiet cell rings no bell: {bytes:?}"
                            );
                        } else {
                            assert!(
                                bytes.ends_with(&wanted),
                                "{cell}: the notice is the frame's last bytes: {bytes:?}"
                            );
                            assert_eq!(
                                count(&bytes, &wanted),
                                1,
                                "{cell}: and it is there once: {bytes:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_notice_is_drawn_with_the_frame_in_one_write_and_waits_for_it_when_the_cap_holds_the_frame_back()
     {
        let mut rig = Rig::new();
        rig.read(Msg::Focus { focused: false }, rig.now);
        rig.send("go");
        drop(rig.draw());
        rig.core(&delta("done"));
        rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
        rig.end(Stop::EndTurn);
        assert_eq!(
            rig.chat.frame(Mono(rig.now)),
            None,
            "inside the cap neither a frame nor the notice is written"
        );
        rig.now += FRAME_MS + 1;
        rig.chat.clock(Mono(rig.now));
        let bytes = rig.chat.frame(Mono(rig.now)).unwrap_or_default();
        assert!(
            bytes.ends_with(b"\x07") && count(&bytes, b"\x07") == 1,
            "the frame that was due carries the notice, once: {bytes:?}"
        );
        assert_eq!(
            rig.chat.frame(Mono(rig.now + 2 * FRAME_MS)),
            None,
            "and nothing is rung again for the same event"
        );
    }

    #[test]
    fn a_card_rings_once_while_away_and_the_turn_end_after_it_rings_again() {
        let mut rig = Rig::new();
        rig.read(Msg::Focus { focused: false }, rig.now);
        rig.send("go");
        drop(rig.draw());
        let mut rings = Vec::new();
        let mut take = |rig: &mut Rig| {
            rig.now += FRAME_MS + 1;
            rig.chat.clock(Mono(rig.now));
            let bytes = rig.chat.frame(Mono(rig.now)).unwrap_or_default();
            rings.push(count(&bytes, b"\x07"));
        };
        drop(ask(&mut rig));
        take(&mut rig);
        rig.core(&planned("c2", "pwd"));
        rig.core(&asked("c2", "pwd"));
        take(&mut rig);
        rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
        rig.end(Stop::EndTurn);
        take(&mut rig);
        assert_eq!(
            rings,
            [1, 0, 1],
            "the first card rings, the next card of the turn does not, the turn's end does"
        );
    }
}

mod modes;
mod orders;
mod program_status;
mod sandbox;
mod speeds;
mod title;
mod workspace;

mod shell_line {
    use tongs_core::entry::{CommandEnd, CommandEntry};
    use tongs_core::journal::JournalError;
    use tongs_core::run::{CommandError, CommandOutcome};
    use tongs_core::store::{StoreError, StoreOp};

    use super::super::Out;
    use super::*;

    fn entry(ended: CommandEnd, output: &str) -> CommandEntry {
        CommandEntry {
            command: "ls".to_owned(),
            ended,
            output: output.to_owned(),
        }
    }

    fn outcome(ended: CommandEnd, output: &str) -> CommandOutcome {
        CommandOutcome {
            entry: entry(ended, output),
            stopped_background: false,
        }
    }

    fn running() -> (Rig, CancellationToken) {
        let mut rig = Rig::with_tree(Shown::default());
        rig.typed("!ls");
        rig.key(Key::plain(KeyCode::Enter));
        assert!(rig.prompts().is_empty(), "a shell line is no prompt");
        let (command, cancel) = rig.shells.remove(0);
        assert_eq!(command, "ls", "the `!` is taken off");
        (rig, cancel)
    }

    #[test]
    fn a_shell_line_is_asked_of_the_runtime_with_a_token_and_holds_the_session() {
        let (rig, cancel) = running();
        assert!(!cancel.is_cancelled());
        assert!(rig.shells.is_empty(), "one command, one action");
        assert_eq!(
            rig.chat.out.turn(),
            Turn::Running,
            "the key router sees a running turn: Esc stops it"
        );
        let held = match &rig.chat.out {
            Out::Live(lanes) => lanes.job.holds(),
            Out::Open(_) | Out::Ended(_) => false,
        };
        assert!(
            held,
            "the command holds the session: a tree read waits for it"
        );
    }

    #[test]
    fn a_command_that_ended_is_drawn_its_turn_ends_and_the_tree_is_read_again() {
        let (mut rig, _cancel) = running();
        rig.chat.shell_done(Finish::Returned(Ok(outcome(
            CommandEnd::Exited { code: 0 },
            "a.txt\nb.txt\n",
        ))));
        let text = rig.draw();
        for wanted in ["! ls", "a.txt", "b.txt", "✓ exit 0"] {
            assert!(text.contains(wanted), "{wanted:?} is on screen:\n{text}");
        }
        assert_eq!(
            rig.chat.out.turn(),
            Turn::Idle,
            "the turn ended with the command"
        );
        assert!(
            rig.chat
                .actions()
                .iter()
                .any(|action| matches!(action, Action::Refresh { .. })),
            "the entry is a node of the tree: it is read again"
        );
        drop(rig.send("and now?"));
    }

    #[test]
    fn escape_fires_the_commands_token_and_its_cancelled_entry_ends_the_turn() {
        let (mut rig, cancel) = running();
        rig.key(Key::plain(KeyCode::Esc));
        assert!(cancel.is_cancelled(), "the command's token fired");
        assert_eq!(
            rig.chat.out.turn(),
            Turn::Cancelling,
            "and the router knows a stop is on its way"
        );
        rig.chat.shell_done(Finish::Returned(Ok(outcome(
            CommandEnd::Cancelled,
            "half\n",
        ))));
        let text = rig.draw();
        assert!(text.contains("◌ cancelled"), "{text}");
        assert_eq!(rig.chat.out.turn(), Turn::Idle);
    }

    #[test]
    fn a_quit_while_the_command_runs_fires_its_token_and_ends_the_chat_once_it_has_returned() {
        let (mut rig, cancel) = running();
        rig.chat.wake(Wake::Signal(Exit::Terminated), rig.at());
        assert!(cancel.is_cancelled(), "the quit stops the command");
        assert_eq!(
            rig.chat.ending(),
            None,
            "the chat waits for the process group to end"
        );
        rig.chat
            .shell_done(Finish::Returned(Ok(outcome(CommandEnd::Cancelled, ""))));
        assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
    }

    #[test]
    fn a_quit_before_the_runtime_took_the_command_withdraws_it() {
        let mut rig = Rig::with_tree(Shown::default());
        rig.typed("!ls");
        rig.key(Key::plain(KeyCode::Enter));
        rig.chat.wake(Wake::Signal(Exit::Terminated), rig.at());
        assert_eq!(
            rig.chat.ending(),
            Some(Exit::Terminated),
            "nothing runs, so the chat ends now"
        );
        assert!(
            !rig.chat
                .actions()
                .iter()
                .any(|action| matches!(action, Action::Shell { .. })),
            "and the command is not started"
        );
        let text = rig.draw();
        assert!(
            text.contains("not_sent"),
            "the row says the request was never sent:\n{text}"
        );
    }

    #[test]
    fn a_command_that_did_not_run_is_a_refusal_row_that_ends_the_turn() {
        for (error, name) in [
            (CommandError::NoShell, "no_shell"),
            (
                CommandError::Busy {
                    session: session(1),
                },
                "busy",
            ),
        ] {
            let (mut rig, _cancel) = running();
            rig.chat.shell_done(Finish::Returned(Err(error)));
            let text = rig.draw();
            assert!(text.contains(name), "{name} is on screen:\n{text}");
            assert_eq!(rig.chat.out.turn(), Turn::Idle, "{name}: the turn ended");
        }
    }

    #[test]
    fn a_command_that_ran_and_could_not_be_recorded_shows_what_it_wrote_and_names_the_lost_record()
    {
        let (mut rig, _cancel) = running();
        rig.chat
            .shell_done(Finish::Returned(Err(CommandError::NotRecorded {
                entry: Box::new(entry(CommandEnd::Exited { code: 0 }, "a.txt\nb.txt\n")),
                error: JournalError::Store(StoreError::Io {
                    op: StoreOp::Append,
                    path: std::path::PathBuf::from("journal"),
                    source: std::io::Error::other("the disk is full"),
                }),
            })));
        let text = rig.draw();
        for wanted in ["! ls", "a.txt", "b.txt", "✓ exit 0"] {
            assert!(
                text.contains(wanted),
                "{wanted:?}: what it printed is still shown:\n{text}"
            );
        }
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for wanted in [
            "it ran; its output is above; the journal could not be written:",
            "the disk is full",
            "(command_not_recorded)",
            "the model will not read it",
        ] {
            assert!(flat.contains(wanted), "{wanted:?} is on screen:\n{flat}");
        }
        assert!(
            flat.find("✓ exit 0") < flat.find("it ran; its output is above"),
            "the output is above the row that names the lost record:\n{flat}"
        );
        assert_eq!(rig.chat.out.turn(), Turn::Idle, "the turn ended");
    }

    #[test]
    fn a_command_that_stopped_a_background_process_tells_the_person_in_a_note_row_before_the_run_ends()
     {
        let (mut rig, _cancel) = running();
        rig.chat.shell_done(Finish::Returned(Ok(CommandOutcome {
            entry: entry(CommandEnd::Exited { code: 0 }, "started\n"),
            stopped_background: true,
        })));
        let text = rig.draw();
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let notice = "a background process was still running when the command ended";
        assert!(
            flat.contains(notice),
            "2026-12-13 (issue #19): a `!` line whose job was stopped with it says so, as a model's call's result does: {text}"
        );
        assert!(
            flat.find("✓ exit 0") < flat.find(notice),
            "the row comes after the command's own, before the run's end: {flat}"
        );
        assert_eq!(rig.chat.out.turn(), Turn::Idle, "the turn ended");

        let (mut rig, _cancel) = running();
        rig.chat.shell_done(Finish::Returned(Ok(outcome(
            CommandEnd::Exited { code: 0 },
            "a.txt\n",
        ))));
        let text = rig.draw();
        assert!(
            !text.contains("background process"),
            "nothing was left running: nothing is said:\n{text}"
        );
    }

    #[test]
    fn a_command_dropped_at_the_end_of_its_grace_says_so() {
        let (mut rig, _cancel) = running();
        rig.key(Key::plain(KeyCode::Esc));
        rig.chat.shell_done(Finish::Dropped);
        let text = rig.draw();
        assert!(text.contains("dropped"), "{text}");
        assert_eq!(rig.chat.out.turn(), Turn::Idle);
    }

    #[test]
    fn a_shell_line_asked_while_a_command_is_out_is_refused_by_name_and_starts_nothing() {
        let (mut rig, cancel) = running();
        rig.chat.shell("pwd".to_owned());
        assert!(
            !rig.chat
                .actions()
                .iter()
                .any(|action| matches!(action, Action::Shell { .. })),
            "no command starts beside a command"
        );
        assert!(!cancel.is_cancelled(), "and the first goes on");
        let text = rig.draw();
        assert!(text.contains("busy"), "{text}");
    }

    #[test]
    fn a_shell_line_asked_while_an_opening_is_out_is_refused_by_name_and_starts_nothing() {
        let mut rig = Rig::with_tree(Shown::default());
        rig.list();
        rig.chat.listed(Ok(listing_of(&[2])));
        rig.key(Key::plain(KeyCode::Enter));
        assert!(
            matches!(rig.chat.actions().as_slice(), [Action::Open { .. }]),
            "the opening is out"
        );
        rig.chat.shell("ls".to_owned());
        assert!(
            rig.shells.is_empty()
                && !rig
                    .chat
                    .actions()
                    .iter()
                    .any(|action| matches!(action, Action::Shell { .. })),
            "no command starts while a session opens"
        );
        let text = rig.draw();
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("command_not_run"), "{text}");
        assert!(
            flat.contains("send it again"),
            "the row says how to ask again:\n{text}"
        );
    }
}

mod model_switch {
    use super::super::{Entry, Out};
    use super::*;
    use tongs_core::tools::{AllPermit, ApprovalMode, ModeSeat};
    use tongs_tui::{CommandWrites, StartFacts};

    use crate::chat::context::Context;
    use crate::chat::engines::{Connected, Moved};

    fn connecting() -> (Rig, CancellationToken) {
        let mut rig = Rig::with_tree(Shown::default());
        rig.chat.engines(
            ["fast", "local", "zai"].map(Engine::named).to_vec(),
            Some("fast".to_owned()),
        );
        rig.typed("/model zai");
        rig.key(Key::plain(KeyCode::Enter));
        assert!(rig.prompts().is_empty(), "a move is no prompt");
        assert!(rig.shells.is_empty(), "a move is no shell line");
        let (engine, cancel) = rig.connects.remove(0);
        assert_eq!(
            engine, "zai",
            "the name typed, as the config file spells it"
        );
        (rig, cancel)
    }

    pub(super) fn moved() -> Connected {
        Connected::Moved(Box::new(Moved {
            effort: crate::effort::Settled::default(),
            cache_release: crate::config::CacheRelease::Off,
            name: "zai".to_owned(),
            engine: EngineId {
                backend: "llama-server".into(),
                served_model: ModelName::new("glm-4.6"),
                fingerprint: "unknown".into(),
            },
            served_by: "api.z.ai".to_owned(),
            address: "api.z.ai".to_owned(),
            window: None,
            context: Context::Unknown,
            reasoning: ReasoningRule::Send,
            info: Vec::new(),
            reach: None,
        }))
    }

    #[test]
    fn a_move_is_asked_of_the_runtime_with_a_token_and_holds_the_session() {
        let (rig, cancel) = connecting();
        assert!(!cancel.is_cancelled());
        assert!(rig.connects.is_empty(), "one move, one action");
        assert_eq!(
            rig.chat.out.turn(),
            Turn::Running,
            "the key router sees a running phase: Esc stops it"
        );
        let held = match &rig.chat.out {
            Out::Live(lanes) => lanes.job.holds(),
            Out::Open(_) | Out::Ended(_) => false,
        };
        assert!(held, "the move holds the session: a tree read waits for it");
    }

    #[test]
    fn a_session_opened_after_a_move_is_headed_by_the_address_and_mode_of_now() {
        let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
        let mut rig = Rig::new();
        rig.chat.modes(Arc::clone(&seat));
        rig.chat.start_facts(StartFacts {
            version: "1.2.3".to_owned(),
            address: "127.0.0.1:18081".to_owned(),
            window: Some(Tokens(262_144)),
            mode: None,
            writes: CommandWrites::Confined { added: 0 },
        });
        rig.chat.open(opening(Began::New));
        drop(rig.chat.actions());
        let text = rig.draw();
        for said in [
            "1.2.3",
            "model   m ∙ 262k context",
            "server  fake ∙ 127.0.0.1:18081",
            "mode    ask ∙ commands write only here",
        ] {
            assert!(text.contains(said), "{said}:\n{text}");
        }
        rig.chat.engines(
            ["fast", "zai"].map(Engine::named).to_vec(),
            Some("fast".to_owned()),
        );
        command(&mut rig, "/model zai");
        drop(rig.prompts());
        rig.chat.connected(Finish::Returned(moved()));
        drop(rig.chat.actions());
        seat.set(ApprovalMode::Plan).unwrap();
        rig.chat.enter(
            session(2),
            Replay::default(),
            Began::New,
            Mono(rig.now),
            Entry::Later,
        );
        let text = rig.draw();
        for said in ["model   glm-4.6\n", "server  api.z.ai\n", "mode    plan ∙ "] {
            assert!(text.contains(said), "{said}:\n{text}");
        }
    }

    #[test]
    fn a_move_that_happened_is_drawn_as_one_row_its_phase_ends_and_the_tree_is_read_again() {
        let (mut rig, _cancel) = connecting();
        rig.chat.connected(Finish::Returned(moved()));
        let text = rig.draw();
        assert!(
            text.contains("now on zai · glm-4.6 on api.z.ai"),
            "the row names the engine of the file, its model and what serves:\n{text}"
        );
        assert_eq!(rig.chat.out.turn(), Turn::Idle, "the phase ended");
        assert!(
            rig.chat
                .actions()
                .iter()
                .any(|action| matches!(action, Action::Refresh { .. })),
            "the tree is read again"
        );
        command(&mut rig, "/model zai");
        assert!(
            rig.chat
                .actions()
                .iter()
                .all(|action| !matches!(action, Action::Connect { .. }))
        );
        let text = rig.draw();
        assert!(text.contains("already on zai"), "{text}");
        drop(rig.send("and now?"));
    }

    // RE-PIN(2026-12-12): the row was a refusal-grammar `context: …` note drawn as `refused:`; it is a sentence
    // drawn as dim information (the first-run audit). What stays true is what this pins: no turn ends, the
    // queued line goes.
    #[test]
    fn what_a_move_says_about_the_servers_window_ends_no_turn_and_the_queued_line_goes() {
        let info = "the server declares a context window of 8192 tokens (at /props) and the config file names none, so the meter counts against it and the chat compacts on its own at 75 % of it — write `context` in the engine's entry to name another";
        for info in [None, Some(info)] {
            let (mut rig, _cancel) = connecting();
            rig.typed("and then this");
            rig.key(Key::plain(KeyCode::Enter));
            let Connected::Moved(mut moved) = moved() else {
                panic!("moved() is a move");
            };
            moved.info = info.map(str::to_owned).into_iter().collect();
            rig.chat
                .connected(Finish::Returned(Connected::Moved(moved)));
            let text = rig.draw();
            assert!(text.contains("now on zai"), "{info:?}: {text}");
            if info.is_some() {
                assert!(text.contains("declares a context window of 8192"), "{text}");
                assert!(
                    !text.contains("refused"),
                    "information, not a refusal: {text}"
                );
            }
            let sent: Vec<String> = rig.prompts().into_iter().map(|(text, _)| text).collect();
            assert_eq!(
                sent,
                ["and then this"],
                "{info:?}: the line queued behind the move is sent, not handed back to the composer"
            );
        }
    }

    #[test]
    fn a_move_to_an_engine_that_is_not_on_this_machine_says_so_unless_the_chat_chose_not_to_show_it()
     {
        let line = crate::reach::text(
            &tongs_core::engine::openai::Endpoint::parse("https://api.z.ai/v1")
                .expect("an address"),
        )
        .expect("a hosted address has a line");
        for (set, shown) in [(None, true), (Some("/set endpoint false"), false)] {
            let mut rig = Rig::with_tree(Shown::default());
            rig.chat.engines(
                ["fast", "zai"].map(Engine::named).to_vec(),
                Some("fast".to_owned()),
            );
            if let Some(set) = set {
                command(&mut rig, set);
                drop(rig.draw());
            }
            command(&mut rig, "/model zai");
            drop(rig.prompts());
            let Connected::Moved(mut moved) = moved() else {
                panic!("moved() is a move");
            };
            moved.reach = Some(line.clone());
            rig.chat
                .connected(Finish::Returned(Connected::Moved(moved)));
            let text = rig.draw().split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(text.contains("now on zai"), "{set:?}: {text}");
            assert_eq!(
                text.contains("the engine is api.z.ai, which is not this machine"),
                shown,
                "{set:?}: the row follows the chat's choice: {text}"
            );
            assert!(
                !text.contains("refused"),
                "{set:?}: information, not a refusal: {text}"
            );
        }
    }

    #[test]
    fn a_move_forgets_the_floor_the_old_engine_held_and_changes_the_header_new_sessions_are_drawn_under()
     {
        let mut rig = Rig::with_tree(Shown::default());
        rig.chat.engines(
            ["fast", "zai"].map(Engine::named).to_vec(),
            Some("fast".to_owned()),
        );
        drop(rig.send("x"));
        rig.end(Stop::EndTurn);
        assert!(
            rig.chat.sent.is_some(),
            "the chat sent the engine this session's request: it holds its floor"
        );
        rig.typed("/model zai");
        rig.key(Key::plain(KeyCode::Enter));
        drop(rig.prompts());
        rig.chat.connected(Finish::Returned(moved()));
        assert_eq!(
            rig.chat.sent, None,
            "the engine now serving has been sent nothing: no session's floor is held"
        );
        let header = rig.chat.header.clone().expect("the chat has a header");
        assert_eq!(
            (header.model.as_str(), header.engine.as_str()),
            ("glm-4.6", "api.z.ai"),
            "a session opened from here is drawn under what serves now"
        );
    }

    #[test]
    fn escape_fires_the_connections_token_and_the_stop_ends_the_phase_on_the_old_engine() {
        let (mut rig, cancel) = connecting();
        rig.key(Key::plain(KeyCode::Esc));
        assert!(cancel.is_cancelled(), "the connection's token fired");
        assert_eq!(rig.chat.out.turn(), Turn::Cancelling);
        rig.chat.connected(Finish::Returned(Connected::Stopped));
        assert_eq!(rig.chat.out.turn(), Turn::Idle);
        let text = rig.draw();
        assert!(
            !text.contains("now on zai"),
            "nothing says the chat moved:\n{text}"
        );
        command(&mut rig, "/model");
        let text = rig.draw();
        assert!(
            text.contains("  ▸ fast   m  in use"),
            "and /model still names the engine the chat started on:\n{text}"
        );
    }

    #[test]
    fn a_quit_while_connecting_fires_its_token_and_ends_the_chat_once_the_task_has_returned() {
        let (mut rig, cancel) = connecting();
        rig.chat.wake(Wake::Signal(Exit::Terminated), rig.at());
        assert!(cancel.is_cancelled(), "the quit stops the connection");
        assert_eq!(rig.chat.ending(), None, "the chat waits for the task");
        rig.chat.connected(Finish::Returned(Connected::Stopped));
        assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
    }

    #[test]
    fn a_quit_before_the_runtime_took_the_connection_withdraws_it() {
        let mut rig = Rig::with_tree(Shown::default());
        rig.chat
            .engines(["fast", "zai"].map(Engine::named).to_vec(), None);
        rig.typed("/model zai");
        rig.key(Key::plain(KeyCode::Enter));
        rig.chat.wake(Wake::Signal(Exit::Terminated), rig.at());
        assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
        assert!(
            !rig.chat
                .actions()
                .iter()
                .any(|action| matches!(action, Action::Connect { .. })),
            "and the connection is not started"
        );
    }

    #[test]
    fn a_move_that_failed_is_the_refusal_row_the_runtime_wrote_and_the_phase_ends() {
        let (mut rig, _cancel) = connecting();
        rig.chat.connected(Finish::Returned(Connected::Failed(
            tongs_core::events::Refusal::of(
                &"connect_failed: zai: connection refused — the chat stays on fast; run /model zai again",
            ),
        )));
        let text = rig.draw();
        assert!(
            text.contains("zai: connection refused")
                && text.contains("(connect_failed)")
                && text.contains("the chat stays on fast"),
            "the refusal names why and says which engine is still in use:\n{text}"
        );
        assert!(!text.contains("now on zai"), "{text}");
        assert_eq!(rig.chat.out.turn(), Turn::Idle);
    }

    #[test]
    fn a_move_dropped_at_the_end_of_its_grace_says_so() {
        let (mut rig, _cancel) = connecting();
        rig.key(Key::plain(KeyCode::Esc));
        rig.chat.connected(Finish::Dropped);
        let text = rig.draw();
        assert!(text.contains("dropped"), "{text}");
        assert_eq!(rig.chat.out.turn(), Turn::Idle);
    }

    #[test]
    fn a_second_move_asked_while_the_first_connects_is_refused_by_name_and_starts_nothing() {
        let (mut rig, cancel) = connecting();
        rig.chat.switch_engine("local".to_owned());
        assert!(
            rig.chat
                .actions()
                .iter()
                .all(|action| !matches!(action, Action::Connect { .. })),
            "one connection at a time"
        );
        assert!(!cancel.is_cancelled(), "and the first goes on");
        let text = rig.draw();
        assert!(text.contains("busy"), "{text}");
    }

    #[test]
    fn a_move_asked_while_a_shell_line_is_out_is_refused_by_name_and_starts_nothing() {
        let mut rig = Rig::with_tree(Shown::default());
        rig.typed("!ls");
        rig.key(Key::plain(KeyCode::Enter));
        drop(rig.prompts());
        assert_eq!(rig.shells.len(), 1, "the command is out");
        rig.chat.switch_engine("zai".to_owned());
        assert!(
            !rig.chat
                .actions()
                .iter()
                .any(|action| matches!(action, Action::Connect { .. })),
            "no connection starts beside a command"
        );
        let text = rig.draw();
        assert!(text.contains("busy"), "{text}");
    }

    #[test]
    fn a_move_asked_while_an_opening_is_out_is_refused_by_name_and_starts_nothing() {
        let mut rig = Rig::with_tree(Shown::default());
        rig.chat.engines(
            ["fast", "zai"].map(Engine::named).to_vec(),
            Some("fast".to_owned()),
        );
        rig.list();
        rig.chat.listed(Ok(listing_of(&[2])));
        rig.key(Key::plain(KeyCode::Enter));
        assert!(
            matches!(rig.chat.actions().as_slice(), [Action::Open { .. }]),
            "the opening is out"
        );
        rig.chat.switch_engine("zai".to_owned());
        assert!(
            rig.connects.is_empty()
                && !rig
                    .chat
                    .actions()
                    .iter()
                    .any(|action| matches!(action, Action::Connect { .. })),
            "no connection starts while a session opens"
        );
        let text = rig.draw();
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("switch_not_started"), "{text}");
        assert!(
            flat.contains("run /model again"),
            "the row says how to ask again:\n{text}"
        );
    }
}

mod shed_tree {
    use tongs_core::journal::{JournalError, ReloadCause};

    use super::*;

    #[test]
    fn opening_tree_on_shed_session_requests_full_reload_and_opens_nothing_on_entry_unavailable() {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        let initial = rig.chat.actions();
        assert!(
            matches!(initial.as_slice(), [Action::Refresh { full: false, .. }]),
            "initial refresh with tree closed uses full: false: {initial:?}"
        );

        rig.chat.refreshed(Ok(Refreshed {
            shown: two_turns(&Target::Branch(entry(9))),
            tip: Some(entry(20)),
            shed: true,
            ..Refreshed::default()
        }));

        rig.key(Key::ctrl('t'));
        assert!(
            !rig.chat.ui.state().tree_open(),
            "the tree waits for the rows that are left out"
        );
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Refresh { full: true, .. }]),
            "opening /tree on a shed tree asks for full reload: {actions:?}"
        );

        rig.chat
            .refreshed(Err(SessionError::Journal(JournalError::EntryUnavailable {
                session: SessionId::from_bytes([1; 16]),
                entry: entry(5),
                line: 4,
                why: ReloadCause::Changed,
            })));
        assert!(
            !rig.chat.ui.state().tree_open(),
            "failed full reload opens no tree instead of showing a partial tree"
        );
        let text = rig.draw();
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("entry_unavailable"),
            "refusal row names entry_unavailable:\n{text}"
        );

        rig.key(Key::ctrl('t'));
        let retry_actions = rig.chat.actions();
        assert!(
            matches!(
                retry_actions.as_slice(),
                [Action::Refresh { full: true, .. }]
            ),
            "reopening /tree retries full reload: {retry_actions:?}"
        );
        rig.chat.refreshed(Ok(Refreshed {
            shown: two_turns(&Target::Branch(entry(9))),
            tip: Some(entry(20)),
            shed: false,
            ..Refreshed::default()
        }));
        assert!(rig.chat.ui.state().tree_open(), "tree opens after reload");

        rig.key(Key::plain(KeyCode::Esc));
        rig.key(Key::ctrl('t'));
        let reopened_actions = rig.chat.actions();
        assert!(
            reopened_actions.is_empty(),
            "reopening already-hydrated tree needs no extra refresh: {reopened_actions:?}"
        );
    }

    fn forked(rows: &[u64]) -> Shown {
        let all = [
            (node(0, None, "start", 0), Target::Branch(entry(8))),
            (node(1, Some(0), "one", 1), Target::Branch(entry(9))),
            (node(2, Some(1), "two", 2), Target::Switch(head("main"))),
            (node(5, Some(1), "two again", 2), Target::Switch(head("b1"))),
        ];
        let mut shown = Shown {
            unused: Some(head("b2")),
            ..Shown::default()
        };
        for (node, target) in all {
            if rows.contains(&node.id.0) {
                let choice = Choice {
                    target,
                    edit: None,
                    retry: None,
                };
                shown.choices.insert(node.id, choice);
                shown.snapshot.nodes.push(node);
            }
        }
        shown.snapshot.active = NodeId(5);
        shown
    }

    fn the_active_path() -> Refreshed {
        Refreshed {
            shown: forked(&[0, 1, 5]),
            tip: Some(entry(20)),
            shed: true,
            ..Refreshed::default()
        }
    }

    fn every_row() -> Refreshed {
        Refreshed {
            shown: forked(&[0, 1, 2, 5]),
            tip: Some(entry(20)),
            ..Refreshed::default()
        }
    }

    #[test]
    fn up_and_enter_pressed_before_the_other_branch_is_read_go_to_the_other_branch() {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        rig.chat.actions();
        rig.chat.refreshed(Ok(the_active_path()));

        rig.choose(1, Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Refresh { full: true, .. }]),
            "the whole tree is read, once, and nothing moves before it: {actions:?}"
        );

        rig.chat.refreshed(Ok(every_row()));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("main")),
            "the row above `two again` is `two`, the other branch: {actions:?}"
        );
    }

    #[test]
    fn a_list_without_the_other_branch_is_not_drawn_as_the_tree() {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        rig.chat.actions();
        rig.chat.refreshed(Ok(the_active_path()));
        rig.key(Key::ctrl('t'));
        let text = rig.draw();
        assert!(!text.contains("esc close"), "not yet:\n{text}");
        rig.chat.refreshed(Ok(every_row()));
        let text = rig.draw();
        assert!(
            text.contains("esc close") && text.contains("─○ two "),
            "it opens with the other branch in it:\n{text}"
        );
    }

    fn unreadable() -> SessionError {
        SessionError::Journal(JournalError::EntryUnavailable {
            session: SessionId::from_bytes([1; 16]),
            entry: entry(5),
            line: 4,
            why: ReloadCause::Changed,
        })
    }

    fn opened_during_a_run() -> Rig {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        rig.chat.actions();
        rig.chat.refreshed(Ok(the_active_path()));
        rig.typed("three");
        rig.key(Key::plain(KeyCode::Enter));
        assert_eq!(rig.prompts().len(), 1, "a run is out");
        rig.key(Key::ctrl('t'));
        assert!(
            rig.chat.ui.state().tree_open(),
            "the journal is not read in a run: the tree opens on what it has"
        );
        rig
    }

    fn run_ends(rig: &mut Rig) {
        rig.chat
            .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
        let actions = rig.chat.actions();
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Refresh { full: true, .. }, Action::ReadBranch]
            ),
            "the whole tree is read at the run's end: {actions:?}"
        );
    }

    #[test]
    fn keys_pressed_as_a_run_ends_under_an_open_tree_move_over_the_other_branch_too() {
        let mut rig = opened_during_a_run();
        run_ends(&mut rig);
        rig.key(Key::plain(KeyCode::Up));
        rig.key(Key::plain(KeyCode::Enter));
        rig.chat.refreshed(Ok(every_row()));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Switch { head: to, .. }] if *to == head("main")),
            "{actions:?}"
        );
    }

    #[test]
    fn a_turn_chosen_during_a_run_is_the_one_enter_goes_to_after_it() {
        let mut rig = opened_during_a_run();
        rig.key(Key::plain(KeyCode::Up));
        run_ends(&mut rig);
        rig.key(Key::plain(KeyCode::Enter));
        rig.chat.refreshed(Ok(every_row()));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(9)),
            "`one` was chosen, and the rows that came in above the cursor do not move it: {actions:?}"
        );
    }

    #[test]
    fn an_open_tree_whose_other_rows_could_not_be_read_closes_and_its_keys_go_nowhere() {
        let mut rig = opened_during_a_run();
        run_ends(&mut rig);
        rig.key(Key::plain(KeyCode::Up));
        rig.key(Key::char('x'));
        rig.key(Key::plain(KeyCode::Enter));
        rig.chat.refreshed(Err(unreadable()));
        let actions = rig.chat.actions();
        assert!(actions.is_empty(), "{actions:?}");
        let text = rig.draw();
        assert!(
            !rig.chat.ui.state().tree_open()
                && text.contains("entry_unavailable")
                && !text.contains("› x"),
            "{text}"
        );
    }

    #[test]
    fn a_tree_already_open_keeps_its_rows_and_its_choice_until_every_row_is_read() {
        for (chosen_first, up_after) in [(true, false), (false, true)] {
            let mut rig = Rig::new();
            rig.chat.open(opening(Began::New));
            let actions = rig.chat.actions();
            assert!(
                matches!(actions.as_slice(), [Action::Refresh { full: false, .. }]),
                "a read that may leave rows out is out: {actions:?}"
            );
            let mut before = forked(&[0, 1, 2]);
            before.snapshot.active = NodeId(2);
            rig.chat.take_tree(Refreshed {
                shown: before,
                ..Refreshed::default()
            });
            rig.key(Key::ctrl('t'));
            if chosen_first {
                rig.key(Key::plain(KeyCode::Up));
            }

            rig.chat.refreshed(Ok(the_active_path()));
            let text = rig.draw();
            assert!(
                text.contains("two") && !text.contains("two again"),
                "a list without the other branch does not take the place of the tree:\n{text}"
            );
            let actions = rig.chat.actions();
            assert!(
                matches!(actions.as_slice(), [Action::Refresh { full: true, .. }]),
                "the rows left out are read: {actions:?}"
            );
            if up_after {
                rig.key(Key::plain(KeyCode::Up));
            }
            rig.key(Key::plain(KeyCode::Enter));
            rig.chat.refreshed(Ok(every_row()));
            let actions = rig.chat.actions();
            let goes = match actions.as_slice() {
                [Action::Branch { at, .. }] => *at == entry(9) && chosen_first,
                [Action::Switch { head: to, .. }] => *to == head("main") && up_after,
                _ => false,
            };
            assert!(goes, "chosen first: {chosen_first}: {actions:?}");
        }
    }

    #[test]
    fn a_tree_whose_left_out_rows_could_not_be_read_is_read_again_when_it_is_opened_again() {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        rig.chat.actions();
        let mut before = forked(&[0, 1, 2]);
        before.snapshot.active = NodeId(2);
        rig.chat.take_tree(Refreshed {
            shown: before,
            ..Refreshed::default()
        });
        rig.key(Key::ctrl('t'));
        rig.chat.refreshed(Ok(the_active_path()));
        rig.chat.actions();
        rig.chat.refreshed(Err(unreadable()));
        assert!(!rig.chat.ui.state().tree_open(), "the read failed");
        rig.chat.actions();

        rig.key(Key::ctrl('t'));
        let text = rig.draw();
        assert!(
            !rig.chat.ui.state().tree_open(),
            "the rows from before the fork are not opened as the whole tree:\n{text}"
        );
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Refresh { full: true, .. }]),
            "every row is asked for again: {actions:?}"
        );
    }

    #[test]
    fn keys_for_a_tree_that_could_not_be_read_do_not_reach_the_composer() {
        let mut rig = Rig::new();
        rig.chat.open(opening(Began::New));
        rig.chat.actions();
        rig.chat.refreshed(Ok(the_active_path()));
        rig.keyed("draft");
        rig.key(Key::ctrl('t'));
        rig.key(Key::plain(KeyCode::Up));
        rig.key(Key::plain(KeyCode::Enter));
        rig.chat.actions();

        rig.chat.refreshed(Err(unreadable()));
        let actions = rig.chat.actions();
        assert!(
            actions.is_empty(),
            "nothing is sent, moved or read again: {actions:?}"
        );
        let text = rig.draw();
        assert!(
            text.contains("entry_unavailable") && text.contains("› draft"),
            "the reason is said and the draft stands:\n{text}"
        );
        rig.keyed(" goes on");
        let text = rig.draw();
        assert!(
            text.contains("› draft goes on"),
            "the chat takes keys again:\n{text}"
        );
    }

    #[test]
    fn blocked_prompt_hook_draws_one_plain_row_without_prompt_blocked_identifier() {
        use tongs_core::events::HookOutcome;
        use tongs_core::hooks::{HookEvent, HookOrigin};

        let mut rig = Rig::new();
        rig.typed("secret prompt");
        rig.key(Key::plain(KeyCode::Enter));
        assert_eq!(rig.prompts().len(), 1, "prompt started");

        rig.core(&Event::Hooked {
            event: HookEvent::UserPrompt,
            hook: "secret-guard".to_owned(),
            origin: HookOrigin::Project,
            tool: None,
            entry: None,
            outcome: HookOutcome::Blocked {
                head: "contains private key".to_owned(),
            },
        });
        rig.chat
            .run_done(Finish::Returned(Err(RunError::PromptBlocked {
                hook: "secret-guard (project)".to_owned(),
                reason: "contains private key".to_owned(),
            })));

        let text = rig.draw();
        assert!(
            text.contains("hook secret-guard (project) blocked the prompt: contains private key"),
            "plain blocked row must appear:\n{text}"
        );
        assert!(
            !text.contains("prompt_blocked"),
            "internal `prompt_blocked` identifier must not appear on screen:\n{text}"
        );
        let hits = text
            .lines()
            .filter(|line| line.contains("secret-guard") || line.contains("blocked the prompt"))
            .count();
        assert_eq!(
            hits, 1,
            "blocked prompt must draw exactly one row, got {hits}:\n{text}"
        );
        assert_eq!(rig.chat.facts().turn, Turn::Idle);
    }

    #[test]
    fn a_message_stopped_in_its_hook_is_said_not_to_be_in_the_session() {
        for lost in [Some(tongs_core::journal::Lost::Message), None] {
            let mut rig = Rig::new();
            rig.typed("fix the test");
            rig.key(Key::plain(KeyCode::Enter));
            rig.chat
                .run_done(Finish::Returned(Ok(tongs_core::run::RunEnd {
                    lost,
                    ..run_end(tongs_core::run::Stop::Cancelled)
                })));
            let text = rig.draw();
            assert_eq!(
                (
                    text.contains("not_sent"),
                    text.contains("the model does not read it")
                ),
                (lost.is_some(), lost.is_some()),
                "{text}"
            );
        }
    }

    #[test]
    fn failed_last_run_matches_project_hook_by_origin_field() {
        use tongs_core::events::HookOutcome;
        use tongs_core::hooks::{HookEvent, HookFailureKind, HookOrigin};
        use tongs_tui::{HookListing, HookRow};

        let mut rig = Rig::new();
        rig.chat.hooks = HookListing {
            off: None,
            hooks: vec![
                HookRow {
                    name: "lint".to_owned(),
                    event: "before tools".to_owned(),
                    matcher: Some("*".to_owned()),
                    command: "/usr/bin/user-lint".to_owned(),
                    failed_last_run: false,
                    project: false,
                },
                HookRow {
                    name: "lint".to_owned(),
                    event: "before tools".to_owned(),
                    matcher: Some("*".to_owned()),
                    command: "/repo/proj-lint".to_owned(),
                    failed_last_run: false,
                    project: true,
                },
            ],
            untrusted_project: None,
        };
        rig.core(&Event::Hooked {
            event: HookEvent::PreTool,
            hook: "lint".to_owned(),
            origin: HookOrigin::Project,
            tool: Some(tongs_core::engine::ToolName::new("shell")),
            entry: None,
            outcome: HookOutcome::Failed {
                error: HookFailureKind::Exit,
                detail: "exited with status 1".to_owned(),
            },
        });
        assert!(!rig.chat.hooks.hooks[0].failed_last_run);
        assert!(rig.chat.hooks.hooks[1].failed_last_run);
    }
}
