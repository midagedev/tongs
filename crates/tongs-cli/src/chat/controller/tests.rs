use std::sync::Arc;

use std::collections::BTreeMap;
use tokio::sync::oneshot;
use tongs_core::engine::{CancellationToken, EngineId, ModelName};
use tongs_core::entry::Ended;
use tongs_core::events::{Event, RunStart, TurnEnd};
use tongs_core::ids::SessionId;
use tongs_core::outcome::{Reused, Usage, Verdict};

use tongs_core::entry::HeadName;
use tongs_core::ids::EntryId;
use tongs_core::run::{Price, RunError, SessionError, Stop};
use tongs_core::tools::Decision;
use tongs_core::units::Tokens as CoreTokens;
use tongs_tui::{
    Config, Depth, Key, KeyCode, Mono, Motion, Msg, NodeId, Price as TreePrice, Theme, Tokens,
    TreeNode, TreeSnapshot, UiEvent,
};

use super::{Action, Controller, FRAME_MS};
use crate::chat::approver::Ask;
use crate::chat::keys::Turn;
use crate::chat::map::Now;
use crate::chat::restore::Replay;
use crate::chat::tests::fixtures::{asked, planned, reported, run_end, turn_ended};
use crate::chat::tests::screen::Screen;
use crate::chat::tree::{Choice, Drawn, Moved, Refreshed, Shown, Target};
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
    /// A refresh the controller asked for is answered with an empty tree.
    fn prompts(&mut self) -> Vec<(String, CancellationToken)> {
        let mut prompts = Vec::new();
        loop {
            let mut refreshes = 0;
            for action in self.chat.actions() {
                match action {
                    Action::Prompt { text, cancel } => prompts.push((text, cancel)),
                    Action::Refresh { .. } => refreshes += 1,
                    Action::Resume { .. }
                    | Action::Branch { .. }
                    | Action::Switch { .. }
                    | Action::Bytes(_) => {}
                }
            }
            if refreshes == 0 {
                return prompts;
            }
            for _ in 0..refreshes {
                self.chat.refreshed(Ok(Refreshed::default()));
            }
        }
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
    assert!(
        !(rig.chat.facts().turn != Turn::Idle),
        "the chat takes a new message"
    );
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
        price: TreePrice {
            reread: Tokens(40),
            seconds: None,
        },
    }
}

/// The tree after two turns: the first answer (Enter: `first`; `r`: a retry from entry 9), the second message
/// (Enter: edit it, branching at entry 10), and the second answer, where the conversation is.
fn two_turns(first: Target) -> Shown {
    Shown {
        snapshot: TreeSnapshot {
            nodes: vec![
                node(0, None, "First.", 1),
                node(1, Some(0), "you: two", 2),
                node(2, Some(1), "Second.", 2),
            ],
            active: NodeId(2),
        },
        choices: BTreeMap::from([
            (
                NodeId(0),
                Choice {
                    target: first,
                    retry: Some(entry(9)),
                },
            ),
            (
                NodeId(1),
                Choice {
                    target: Target::Edit {
                        at: entry(10),
                        text: "two".into(),
                    },
                    retry: None,
                },
            ),
        ]),
        unused: Some(head("b1")),
    }
}

fn no_floor() -> Price {
    Price::NoFloor {
        prompt: CoreTokens::new(40),
        time: None,
    }
}

impl Rig {
    /// A rig whose first refresh brought `shown`.
    fn with_tree(shown: Shown) -> Self {
        let mut rig = Self::new();
        rig.chat.open(Replay::default(), false);
        let actions = rig.chat.actions();
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Refresh {
                    moved: None,
                    card: false
                }]
            ),
            "the chat reads the tree first: {actions:?}"
        );
        rig.chat.refreshed(Ok(Refreshed {
            shown,
            ..Refreshed::default()
        }));
        rig
    }

    /// Opens the tree, moves `up` rows up from the active node, and presses `key` there.
    fn choose(&mut self, up: usize, key: Key) {
        self.key(Key::ctrl('t'));
        for _ in 0..up {
            self.key(Key::plain(KeyCode::Up));
        }
        self.key(key);
    }
}

#[test]
fn enter_on_a_message_in_the_tree_branches_before_it_and_puts_it_back_in_the_composer() {
    let mut rig = Rig::with_tree(two_turns(Target::Branch(entry(10))));
    rig.choose(1, Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { at, name }] if *at == entry(10) && *name == head("b1")),
        "a new head at the edit point: {actions:?}"
    );
    rig.typed("held");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(
        rig.prompts().is_empty(),
        "a message sent while the move is out waits for it"
    );
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(10),
        entry: entry(11),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Refresh {
                moved: Some(Moved::Branched { .. }),
                card: false
            }]
        ),
        "the tree after the move is read: {actions:?}"
    );
    rig.chat.refreshed(Ok(Refreshed {
        shown: two_turns(Target::Branch(entry(10))),
        drawn: Some(Drawn {
            rule: Some(UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Tokens(0),
            }),
            replay: Replay::default(),
        }),
        card: None,
    }));
    let prompts = rig.prompts();
    assert_eq!(
        prompts.first().map(|(text, _)| text.as_str()),
        Some("held"),
        "the held message goes once the move is drawn"
    );
    let text = rig.draw();
    assert!(text.contains("forked from turn 1"), "the rule:\n{text}");
    assert!(
        text.lines().any(|line| line.starts_with("› two")),
        "the edited message is back in the composer:\n{text}"
    );
}

#[test]
fn r_on_an_answer_in_the_tree_branches_where_its_request_ended_and_sends_it_again() {
    let mut rig = Rig::with_tree(two_turns(Target::Branch(entry(10))));
    rig.choose(2, Key::char('r'));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Branch { at, .. }] if *at == entry(9)),
        "a new head at the retry point: {actions:?}"
    );
    rig.core(&Event::Branched {
        head: head("b1"),
        at: entry(9),
        entry: entry(12),
        price: no_floor(),
    });
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.actions().len(), 1, "the refresh");
    rig.chat.refreshed(Ok(Refreshed::default()));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Resume { .. }]),
        "the request is sent again: {actions:?}"
    );
    assert!((rig.chat.facts().turn != Turn::Idle), "a run is on");
}

#[test]
fn the_open_tree_takes_esc_before_the_cancel_and_moves_nothing_while_a_run_is_on() {
    let mut rig = Rig::with_tree(two_turns(Target::Branch(entry(10))));
    let cancel = rig.send("hi");
    rig.key(Key::ctrl('t'));
    rig.key(Key::plain(KeyCode::Esc));
    assert!(!cancel.is_cancelled(), "Esc closes the tree first");
    rig.choose(1, Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Bytes(bell)] if bell == b"\x07"),
        "a move while a run is on rings the bell: {actions:?}"
    );
    rig.key(Key::plain(KeyCode::Esc));
    assert!(cancel.is_cancelled(), "with the tree closed, Esc cancels");
}

#[test]
fn a_refused_move_is_a_named_row_and_moves_nothing() {
    let mut rig = Rig::with_tree(two_turns(Target::Branch(entry(10))));
    rig.choose(2, Key::plain(KeyCode::Enter));
    assert_eq!(rig.chat.actions().len(), 1, "the branch");
    rig.chat.move_done(Err(SessionError::HeadExists {
        head: head("b1"),
        at: entry(10),
    }));
    assert!(rig.chat.actions().is_empty(), "no refresh");
    let text = rig.draw();
    assert!(text.contains("head_exists"), "named:\n{text}");
}

#[test]
fn a_switch_replays_the_other_path_unless_the_composer_may_hold_text() {
    for draft in [false, true] {
        let mut rig = Rig::with_tree(two_turns(Target::Switch(head("b1"))));
        if draft {
            rig.typed("half a thought");
        }
        rig.choose(2, Key::plain(KeyCode::Enter));
        let actions = rig.chat.actions();
        assert!(
            matches!(actions.as_slice(), [Action::Switch { head: to }] if *to == head("b1")),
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
            shown: two_turns(Target::Branch(entry(10))),
            drawn: Some(Drawn {
                rule: Some(UiEvent::Forked {
                    from_turn: 1,
                    kept_tokens: Tokens(0),
                }),
                replay: Replay {
                    messages: vec![
                        Msg::Event(UiEvent::TurnEnded),
                        Msg::Paste {
                            text: "other two".into(),
                        },
                        Msg::Key(Key::plain(KeyCode::Enter)),
                        Msg::Event(UiEvent::TurnStarted),
                        Msg::Event(UiEvent::TextDelta {
                            text: "Other second.".into(),
                        }),
                        Msg::Event(UiEvent::TurnEnded),
                    ],
                    end: Mono(5),
                },
            }),
            card: None,
        }));
        assert!(
            rig.prompts().is_empty(),
            "a replayed message is not sent again"
        );
        let text = rig.draw();
        assert!(text.contains("forked from turn 1"), "the rule:\n{text}");
        if draft {
            assert!(
                text.contains("not_shown") && !text.contains("Other second."),
                "the replay would go through the composer:\n{text}"
            );
            assert!(text.contains("half a thought"), "the text stays:\n{text}");
        } else {
            assert!(
                text.contains("other two") && text.contains("Other second."),
                "b1's turn past the parting:\n{text}"
            );
            assert!(
                text.find("forked from turn 1") < text.find("other two"),
                "the rule comes before the turns past it:\n{text}"
            );
        }
    }
}

#[test]
fn a_reopened_session_asks_for_its_card_and_shows_it() {
    let mut rig = Rig::new();
    rig.chat.open(Replay::default(), true);
    let actions = rig.chat.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Refresh { card: true, .. }]),
        "{actions:?}"
    );
    rig.chat.refreshed(Ok(Refreshed {
        card: Some(UiEvent::Resumed {
            turns: 2,
            warm: Tokens(0),
            will_reread: Tokens(1_400),
            seconds: None,
        }),
        ..Refreshed::default()
    }));
    let text = rig.draw();
    assert!(text.contains("resumed · 2 turns"), "the card:\n{text}");
    assert!(text.contains("1.4k"), "what it will re-read:\n{text}");
}

#[test]
fn a_refresh_asked_while_one_is_out_is_asked_once_when_it_comes_back() {
    let mut rig = Rig::new();
    rig.chat.open(Replay::default(), false);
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
        rig.chat.actions().is_empty(),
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
