use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::*;
use super::{drawn, enter, event, state, type_text};
use crate::event::{Cut, Edited, Engine, FileListing, Held};

const COLS: u16 = 24;
const SENT: &str = "sent before this";
const EARLIER: &str = "earlier";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Word,
    Query,
    Mention,
    Command,
    Model,
    Theme,
    Shell,
    Jamo,
    Paste,
    NewLine,
    Enter,
    Backspace,
    DeleteWord,
    DeleteToStart,
    DeleteToEnd,
    Undo,
    Redo,
    Up,
    Down,
    Left,
    Start,
    Tab,
    Esc,
    CtrlC,
    Search,
    Editor,
    Help,
    Done,
    Stopped,
    Read,
    Listed,
    Narrow,
}

const ACTS: [Act; 32] = [
    Act::Word,
    Act::Query,
    Act::Mention,
    Act::Command,
    Act::Model,
    Act::Theme,
    Act::Shell,
    Act::Jamo,
    Act::Paste,
    Act::NewLine,
    Act::Enter,
    Act::Backspace,
    Act::DeleteWord,
    Act::DeleteToStart,
    Act::DeleteToEnd,
    Act::Undo,
    Act::Redo,
    Act::Up,
    Act::Down,
    Act::Left,
    Act::Start,
    Act::Tab,
    Act::Esc,
    Act::CtrlC,
    Act::Search,
    Act::Editor,
    Act::Help,
    Act::Done,
    Act::Stopped,
    Act::Read,
    Act::Listed,
    Act::Narrow,
];

impl Act {
    const fn takes_words_away(self) -> bool {
        matches!(
            self,
            Act::Backspace
                | Act::DeleteWord
                | Act::DeleteToStart
                | Act::DeleteToEnd
                | Act::Undo
                | Act::Redo
                | Act::Esc
                | Act::CtrlC
        )
    }
}

struct Desk {
    state: State,
    words: usize,
    has_made_it_again: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Start {
    Message,
    Edit,
}

impl Desk {
    fn new(start: Start) -> Desk {
        let mut state = state(COLS, 14);
        event(
            &mut state,
            UiEvent::Opened {
                model: "m".to_owned(),
                engine: "e".to_owned(),
                folder: "~/f".to_owned(),
                held: Held::Empty,
            },
        );
        let engines = ["fast", "local"].map(|name| Engine {
            name: name.to_owned(),
        });
        event(
            &mut state,
            UiEvent::Engines {
                engines: engines.to_vec(),
                chosen: Some("local".to_owned()),
            },
        );
        type_text(&mut state, SENT);
        enter(&mut state);
        event(&mut state, UiEvent::TurnStarted);
        event(&mut state, UiEvent::TurnEnded { stop: Stop::Done });
        let mut desk = Desk {
            state,
            words: 0,
            has_made_it_again: false,
        };
        if start == Start::Edit {
            let mut tree = super::tree_with_prompts();
            for node in &mut tree.nodes {
                node.prompt = node.prompt.take().map(|_| EARLIER.to_owned());
            }
            event(&mut desk.state, UiEvent::TreeChanged { tree });
            desk.act(Act::Word);
            desk.key(Key::ctrl('t'));
            desk.key(Key::char('e'));
            assert!(desk.state.is_editing());
        }
        desk
    }

    fn word(&mut self) -> String {
        self.words += 1;
        format!("Q{}", self.words)
    }

    fn key(&mut self, key: Key) -> Vec<Effect> {
        reduce(&mut self.state, Msg::Key(key))
    }

    fn act(&mut self, act: Act) {
        let was_it = self.state.composer.text() == SENT;
        self.play(act);
        // WHY: a person who changes an old prompt and then deletes what they added has made that text themselves.
        let takes = [
            Act::Backspace,
            Act::DeleteWord,
            Act::DeleteToEnd,
            Act::DeleteToStart,
        ];
        self.has_made_it_again |=
            takes.contains(&act) && !was_it && self.state.composer.text() == SENT;
    }

    fn play(&mut self, act: Act) {
        match act {
            Act::Word => {
                let word = self.word();
                type_text(&mut self.state, &format!("{word} "));
            }
            Act::Query => type_text(&mut self.state, "e"),
            Act::Mention => type_text(&mut self.state, "@a"),
            Act::Command => type_text(&mut self.state, "/mo"),
            Act::Model => type_text(&mut self.state, "/model"),
            Act::Theme => type_text(&mut self.state, "/theme"),
            Act::Shell => type_text(&mut self.state, "!ls"),
            Act::Jamo => type_text(&mut self.state, "\u{1100}\u{1161}"),
            Act::Paste => {
                let text = format!("{}\r\n\t{} ", self.word(), self.word());
                reduce(&mut self.state, Msg::Paste { text });
            }
            Act::NewLine => drop(self.key(Key::ctrl('j'))),
            Act::Enter => drop(self.key(Key::plain(KeyCode::Enter))),
            Act::Backspace => drop(self.key(Key::plain(KeyCode::Backspace))),
            Act::DeleteWord => drop(self.key(Key::ctrl('w'))),
            Act::DeleteToStart => drop(self.key(Key::ctrl('u'))),
            Act::DeleteToEnd => drop(self.key(Key::ctrl('k'))),
            Act::Undo => drop(self.key(Key::ctrl('z'))),
            Act::Redo => drop(self.key(Key {
                code: KeyCode::Char('z'),
                mods: crate::msg::Mods {
                    alt: true,
                    ..crate::msg::Mods::default()
                },
            })),
            Act::Up => drop(self.key(Key::plain(KeyCode::Up))),
            Act::Down => drop(self.key(Key::plain(KeyCode::Down))),
            Act::Left => drop(self.key(Key {
                code: KeyCode::Left,
                mods: crate::msg::Mods {
                    alt: true,
                    ..crate::msg::Mods::default()
                },
            })),
            Act::Start => drop(self.key(Key::ctrl('a'))),
            Act::Tab => drop(self.key(Key::plain(KeyCode::Tab))),
            Act::Esc => drop(self.key(Key::plain(KeyCode::Esc))),
            Act::CtrlC => drop(self.key(Key::ctrl('c'))),
            Act::Search => drop(self.key(Key::ctrl('r'))),
            Act::Editor => {
                let opened = self.key(Key::ctrl('g'));
                if let Some(Effect::OpenEditor { text }) = opened.into_iter().next() {
                    let text = format!("{text}{} ", self.word());
                    let edited = Edited::Text { text };
                    event(&mut self.state, UiEvent::Edited { edited });
                }
            }
            Act::Help => type_text(&mut self.state, "?"),
            Act::Done => self.ends(Stop::Done),
            Act::Stopped => self.ends(Stop::Cancelled),
            Act::Read => {
                let entries = vec!["older one".to_owned(), "가 older".to_owned()];
                event(&mut self.state, UiEvent::HistoryRead { entries });
            }
            Act::Listed => {
                let listing = FileListing {
                    files: vec!["a/b.rs".to_owned(), "a c.md".to_owned()],
                    cut: Cut::Whole,
                    left_out: 0,
                };
                event(&mut self.state, UiEvent::FilesListed { listing });
            }
            Act::Narrow => {
                reduce(&mut self.state, Msg::Resize { cols: 9, rows: 6 });
            }
        }
    }

    fn ends(&mut self, stop: Stop) {
        if matches!(self.state.mode, Mode::Running(_)) {
            event(&mut self.state, UiEvent::TurnStarted);
            event(&mut self.state, UiEvent::TurnEnded { stop });
        }
    }

    fn kept(&self) -> String {
        let mut kept = self.state.composer.covered_texts();
        kept.extend(super::queued(&self.state));
        kept.push(self.state.draft_under_edit.text.clone());
        kept.join("\n")
    }

    fn live(&self) -> Vec<String> {
        let kept = self.kept();
        (1..=self.words)
            .map(|n| format!("Q{n}"))
            .filter(|word| kept.contains(word.as_str()))
            .collect()
    }
}

fn judged(start: Start, order: &[Act]) -> Option<String> {
    let (last, before) = order.split_last()?;
    let mut desk = Desk::new(start);
    for act in before {
        desk.act(*act);
    }
    let live = desk.live();
    let was_editing = desk.state.is_editing();
    let was_searching = desk.state.composer.is_searching();
    let was = (
        desk.state.composer.text().to_owned(),
        desk.state.composer.caret_byte(),
    );
    let under = live
        .iter()
        .filter(|word| !was.0.contains(word.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    desk.act(*last);
    let mut holds = desk.kept();
    if matches!(last, Act::Undo | Act::Redo) && under.iter().any(|word| !holds.contains(word)) {
        return Some("a word under the text went with an undo".to_owned());
    }
    if *last == Act::Enter
        && was_editing
        && !desk.state.is_editing()
        && !before.contains(&Act::NewLine)
        && desk
            .state
            .composer
            .text()
            .lines()
            .any(|line| line == EARLIER)
    {
        return Some("the prompt of an edit comes back as a draft".to_owned());
    }
    holds.push('\n');
    holds.push_str(&desk.state.composer.sent_texts().join("\n"));
    if last.takes_words_away() {
        holds.push('\n');
        holds.push_str(&desk.state.composer.undone_texts().join("\n"));
    }
    // WHY: a caret that Up put inside a word splits that word with what is typed next.
    let splits_a_word = was.0.get(..was.1).is_some_and(|head| head.ends_with('Q'));
    if !splits_a_word && live.iter().any(|word| !holds.contains(word.as_str())) {
        return Some("a word that was typed is nowhere".to_owned());
    }
    let (text, at) = (
        desk.state.composer.text().to_owned(),
        desk.state.composer.caret_byte(),
    );
    if !text.is_char_boundary(at) {
        return Some("the caret is inside a character".to_owned());
    }
    let (col, row) = desk.state.composer.caret(desk.state.cols);
    let rows = desk.state.composer.rows(desk.state.cols);
    if row >= rows.len()
        || col
            >= desk
                .state
                .cols
                .saturating_sub(crate::composer::PROMPT_WIDTH)
    {
        return Some(format!("the caret stands at {col}, outside its rows"));
    }
    for cells in drawn(&desk.state) {
        if cells.len() != usize::from(desk.state.cols) {
            return Some("a row is not as wide as the screen".to_owned());
        }
    }
    if *last == Act::Undo && !was_searching && text != was.0 {
        desk.act(Act::Redo);
        if desk.state.composer.text() != was.0 {
            return Some("redo does not bring back what undo took".to_owned());
        }
    }
    if *last == Act::Search && !was_searching && desk.state.composer.is_searching() {
        desk.act(Act::Query);
        desk.act(Act::Esc);
        if (desk.state.composer.text(), desk.state.composer.caret_byte()) != (was.0.as_str(), was.1)
        {
            return Some("a search that is left changes the text".to_owned());
        }
    }
    let enters = order.iter().filter(|act| **act == Act::Enter).count();
    if desk.state.menu.is_none()
        && enters < 2
        && desk.state.palette != Desk::new(start).state.palette
    {
        return Some("a theme that was only looked at is kept".to_owned());
    }
    let live = desk.live();
    let sent = desk.state.composer.sent_texts().join("\n");
    let queued = super::queued(&desk.state).join("\n");
    let unsent = live.iter().any(|word| !sent.contains(word.as_str()));
    let is_recalled = desk.state.composer.is_recalled()
        || desk.state.composer.text() == SENT && !desk.has_made_it_again;
    let covered = desk.state.composer.covered_texts();
    let is_told = desk.state.leave();
    if unsent && !is_told {
        return Some("the end of the chat does not tell of a word that was not sent".to_owned());
    }
    let is_theirs = covered.iter().skip(1).any(|text| text.contains(SENT));
    if is_recalled && unsent && !is_theirs && desk.state.composer.text().contains(SENT) {
        return Some("a recalled prompt is joined to the draft".to_owned());
    }
    let shown = format!("{}\n{queued}\n{sent}", desk.state.composer.text());
    if live.iter().any(|word| !shown.contains(word.as_str())) {
        return Some("the end of the chat does not show a word that was not sent".to_owned());
    }
    None
}

type Found = BTreeMap<String, (usize, Vec<Act>)>;

fn explored(acts: &[Act], depth: u32) -> (usize, Found) {
    let count = (1..=depth).map(|n| acts.len().pow(n)).sum::<usize>();
    let next = AtomicUsize::new(0);
    let total = Mutex::new(Found::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, std::num::NonZero::get) {
            scope.spawn(|| {
                let mut found = Found::new();
                loop {
                    let mut at = next.fetch_add(1, Ordering::Relaxed);
                    if at >= count {
                        break;
                    }
                    let mut length = 1;
                    while at >= acts.len().pow(length) {
                        at -= acts.len().pow(length);
                        length += 1;
                    }
                    let order: Vec<Act> = (0..length)
                        .map(|place| acts[at / acts.len().pow(place) % acts.len()])
                        .collect();
                    for start in [Start::Message, Start::Edit] {
                        if let Some(kind) = judged(start, &order) {
                            let kind = format!("{kind}, from {start:?}, by {:?}", order.last());
                            let entry = found.entry(kind).or_insert_with(|| (0, order.clone()));
                            entry.0 += 1;
                        }
                    }
                }
                let mut all = total.lock().unwrap();
                for (kind, (times, order)) in found {
                    let entry = all.entry(kind).or_insert_with(|| (0, order.clone()));
                    entry.0 += times;
                    if order.len() < entry.1.len() {
                        entry.1 = order;
                    }
                }
            });
        }
    });
    (count, total.into_inner().unwrap())
}

fn hold(acts: &[Act], depth: u32) {
    let (count, found) = explored(acts, depth);
    let told: Vec<String> = found
        .iter()
        .map(|(kind, (times, order))| format!("{times} x {kind}: {order:?}"))
        .collect();
    println!(
        "{count} orders of up to {depth} of {} acts, twice",
        acts.len()
    );
    assert!(told.is_empty(), "{count} orders\n{}", told.join("\n"));
}

const RECALLS: [Act; 11] = [
    Act::Word,
    Act::Query,
    Act::Model,
    Act::Up,
    Act::Down,
    Act::CtrlC,
    Act::DeleteToStart,
    Act::Undo,
    Act::Redo,
    Act::Search,
    Act::Enter,
];

#[test]
fn no_order_of_two_acts_loses_a_word_or_breaks_the_composer() {
    hold(&ACTS, 2);
    hold(&RECALLS, 3);
}

#[test]
#[ignore = "longer orders"]
fn no_longer_order_of_acts_loses_a_word_or_breaks_the_composer() {
    hold(&ACTS, 4);
}

#[test]
#[ignore = "longer orders"]
fn no_order_of_five_acts_around_a_recalled_prompt_loses_a_draft() {
    hold(&RECALLS, 5);
}
