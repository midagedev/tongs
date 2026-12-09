//! The state of the UI and the one function that changes it.
//!
//! `reduce(&mut State, Msg) -> Vec<Effect>` reads no clock and does no I/O: time is whatever the latest
//! [`Msg::Tick`] said, so a recorded log of messages gives the same state and the same frames every time. Lines that
//! became final while reducing wait in the state until [`commit`] hands them to the presenter, which writes each once
//! into the terminal's scrollback.

use crate::cards::{
    ToolEnd, fork_rule, prompt_echo, reasoning_done, refusal_rows, resume_card, tool_done,
};
use crate::composer::{Composer, Outcome};
use crate::event::{Mono, Tokens, UiEvent, UiVerdict, WaitKind};
use crate::meter::meter_line;
use crate::msg::{Effect, Key, KeyCode, Msg};
use crate::status::{Motion, TICK_MS};
use crate::stream::{Layout, Stream};
use crate::style::{Depth, Palette, Theme};
use crate::text::Line;
use crate::tree::TreeModel;
use crate::view::plan;

/// What the UI needs to know before the first message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Terminal width in columns.
    pub cols: u16,
    /// Terminal height in rows.
    pub rows: u16,
    /// The colour theme.
    pub theme: Theme,
    /// How many colours the terminal has.
    pub depth: Depth,
    /// Whether things move.
    pub motion: Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Running { since: Mono },
}

#[derive(Debug)]
pub(crate) struct RunningTool {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) command: Option<String>,
    pub(crate) since: Mono,
}

#[derive(Debug)]
pub(crate) struct Approval {
    pub(crate) id: u64,
    pub(crate) tool: String,
    pub(crate) summary: String,
    pub(crate) since: Mono,
}

/// Reasoning in progress: only its last line is ever shown.
#[derive(Debug, Default)]
pub(crate) struct Reasoning {
    /// The line being written.
    pub(crate) current: String,
    /// Lines that ended with content.
    pub(crate) done: usize,
    /// The last of those.
    pub(crate) last_done: String,
}

const REASONING_LINE_CAP: usize = 4096;

impl Reasoning {
    fn push(&mut self, text: &str) {
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                if self.current.trim().is_empty() {
                    self.current.clear();
                } else {
                    self.done += 1;
                    self.last_done = std::mem::take(&mut self.current);
                }
            }
            self.current.push_str(part);
        }
        if self.current.len() > REASONING_LINE_CAP {
            let mut cut = self.current.len() - REASONING_LINE_CAP;
            while !self.current.is_char_boundary(cut) {
                cut += 1;
            }
            self.current.drain(..cut);
        }
    }

    /// The line to show: the one being written, or the last that ended.
    pub(crate) fn shown(&self) -> &str {
        if self.current.trim().is_empty() {
            self.last_done.trim()
        } else {
            self.current.trim()
        }
    }

    fn lines(&self) -> usize {
        self.done + usize::from(!self.current.trim().is_empty())
    }
}

/// Everything the UI knows.
#[derive(Debug)]
pub struct State {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) palette: Palette,
    pub(crate) motion: Motion,
    pub(crate) now: Mono,
    pub(crate) focused: bool,
    pub(crate) phase: Phase,
    pub(crate) stream: Stream,
    pub(crate) reasoning: Option<Reasoning>,
    pub(crate) tools: Vec<RunningTool>,
    pub(crate) approval: Option<Approval>,
    pub(crate) wait: Option<(WaitKind, Mono)>,
    usage: Option<(Tokens, Tokens, UiVerdict)>,
    answer: String,
    pub(crate) composer: Composer,
    pub(crate) tree: TreeModel,
    pub(crate) overlay: bool,
    pending: Vec<Line>,
}

impl State {
    /// A fresh state for a terminal of the configured size.
    #[must_use]
    pub fn new(config: Config) -> State {
        State {
            cols: config.cols.max(1),
            rows: config.rows.max(1),
            palette: Palette::new(config.theme, config.depth),
            motion: config.motion,
            now: Mono(0),
            focused: true,
            phase: Phase::Idle,
            stream: Stream::default(),
            reasoning: None,
            tools: Vec::new(),
            approval: None,
            wait: None,
            usage: None,
            answer: String::new(),
            composer: Composer::default(),
            tree: TreeModel::default(),
            overlay: false,
            pending: Vec::new(),
        }
    }

    /// Whether a turn is running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Running { .. })
    }

    /// Milliseconds until the runtime should send the next [`Msg::Tick`], or `None` when nothing on screen changes with
    /// time. The ember moves every tick; with reduced motion, or in a window that lost focus, only the elapsed
    /// counters change and once a second is enough.
    #[must_use]
    pub fn tick_interval(&self) -> Option<u64> {
        if self.overlay || !self.is_running() {
            return None;
        }
        Some(if self.motion == Motion::Full && self.focused {
            TICK_MS
        } else {
            1000
        })
    }

    pub(crate) fn stream_layout(&self) -> Layout {
        Layout {
            width: self.cols,
            budget: plan(self).tail,
            palette: self.palette,
        }
    }

    fn push_lines(&mut self, lines: impl IntoIterator<Item = Line>) {
        self.pending.extend(lines);
    }

    /// Re-fits the open block of the streaming message to the room the screen has now.
    fn resettle(&mut self) {
        let layout = self.stream_layout();
        let lines = self.stream.relayout(layout);
        self.push_lines(lines);
    }

    fn flush_stream(&mut self) {
        let layout = self.stream_layout();
        let lines = self.stream.finish(layout);
        self.push_lines(lines);
    }

    fn flush_reasoning(&mut self) {
        if let Some(reasoning) = self.reasoning.take() {
            let shown = reasoning.shown();
            if !shown.is_empty() {
                let line = reasoning_done(shown, reasoning.lines(), self.cols, self.palette);
                self.push_lines([line]);
            }
        }
    }

    fn ensure_running(&mut self) {
        if !self.is_running() {
            self.phase = Phase::Running { since: self.now };
            self.usage = None;
            self.answer.clear();
        }
    }

    fn since_ms(&self, since: Mono) -> u64 {
        self.now.since(since)
    }

    fn finish_tools(&mut self) {
        for tool in std::mem::take(&mut self.tools) {
            let took = self.since_ms(tool.since);
            let line = tool_done(
                &tool.name,
                tool.command.as_deref(),
                ToolEnd::Interrupted,
                took,
                self.cols,
                self.palette,
            );
            self.push_lines([line]);
        }
    }

    fn footer(&mut self) {
        if let Some((reused, reread, verdict)) = self.usage.take() {
            let line = meter_line(reused, reread, &verdict, self.cols, self.palette);
            self.push_lines([Line::new(), line]);
        }
    }

    fn tool_finished(&mut self, id: u64, exit: Option<i32>) {
        let started = self.tools.iter().position(|tool| tool.id == id);
        let line = if let Some(index) = started {
            let tool = self.tools.remove(index);
            let ran_for = self.since_ms(tool.since);
            let (command, end) = (tool.command.as_deref(), ToolEnd::Done(exit));
            tool_done(&tool.name, command, end, ran_for, self.cols, self.palette)
        } else {
            let name = format!("tool #{id}");
            tool_done(&name, None, ToolEnd::Unknown, 0, self.cols, self.palette)
        };
        self.wait = None;
        self.push_lines([line]);
    }

    /// A refusal ends the turn: the transcript gets it in its grammar, wrapped, where the person is already looking.
    fn refused(&mut self, reason: &str, next_step: &str) {
        self.flush_reasoning();
        self.flush_stream();
        self.finish_tools();
        let mut lines = refusal_rows(reason, next_step, self.cols, self.palette);
        lines.push(Line::new());
        self.push_lines(lines);
        self.phase = Phase::Idle;
        self.approval = None;
        self.wait = None;
        self.usage = None;
    }

    fn on_event(&mut self, event: UiEvent) {
        match event {
            UiEvent::TurnStarted => {
                self.ensure_running();
            }
            UiEvent::TextDelta { text } => {
                self.ensure_running();
                self.flush_reasoning();
                self.wait = None;
                self.answer.push_str(&text);
                let layout = self.stream_layout();
                let lines = self.stream.push(&text, layout);
                self.push_lines(lines);
            }
            UiEvent::ReasoningDelta { text } => {
                self.ensure_running();
                self.wait = None;
                self.reasoning
                    .get_or_insert_with(Reasoning::default)
                    .push(&text);
            }
            UiEvent::ToolStarted { id, name, command } => {
                self.ensure_running();
                self.flush_reasoning();
                self.flush_stream();
                self.tools.push(RunningTool {
                    id,
                    name,
                    command,
                    since: self.now,
                });
            }
            UiEvent::ToolFinished { id, exit } => self.tool_finished(id, exit),
            UiEvent::ApprovalRequested { id, tool, summary } => {
                self.ensure_running();
                self.flush_reasoning();
                self.flush_stream();
                self.approval = Some(Approval {
                    id,
                    tool,
                    summary,
                    since: self.now,
                });
            }
            UiEvent::Wait { kind, since } => self.wait = Some((kind, since)),
            UiEvent::Refusal { reason, next_step } => self.refused(&reason, &next_step),
            UiEvent::Usage {
                reused,
                reread,
                verdict,
            } => {
                if self.is_running() {
                    self.usage = Some((reused, reread, verdict));
                } else {
                    let line = meter_line(reused, reread, &verdict, self.cols, self.palette);
                    self.push_lines([line, Line::new()]);
                }
            }
            UiEvent::Forked {
                from_turn,
                kept_tokens,
            } => {
                let line = fork_rule(from_turn, kept_tokens, self.cols, self.palette);
                self.push_lines([line]);
            }
            UiEvent::TreeChanged { tree } => self.tree.set(tree),
            UiEvent::Resumed {
                turns,
                warm,
                will_reread,
                seconds,
            } => {
                let mut lines =
                    resume_card(turns, warm, will_reread, seconds, self.cols, self.palette);
                lines.push(Line::new());
                self.push_lines(lines);
            }
            UiEvent::TurnEnded => {
                if self.is_running() {
                    self.flush_reasoning();
                    self.flush_stream();
                    self.finish_tools();
                    self.footer();
                    if self.pending.last().is_some_and(|line| !line.is_empty()) {
                        self.push_lines([Line::new()]);
                    }
                }
                self.phase = Phase::Idle;
                self.approval = None;
                self.wait = None;
            }
        }
    }

    fn submit(&mut self) -> Vec<Effect> {
        if self.is_running() {
            return vec![Effect::Bell];
        }
        let Some(text) = self.composer.take_submit() else {
            return Vec::new();
        };
        let mut lines = prompt_echo(&text, self.cols, self.palette);
        lines.push(Line::new());
        self.push_lines(lines);
        self.phase = Phase::Running { since: self.now };
        self.usage = None;
        self.answer.clear();
        vec![Effect::Submit { text }]
    }

    fn ctrl_c(&mut self) -> Vec<Effect> {
        if self.is_running() {
            vec![Effect::Interrupt]
        } else if self.composer.is_empty() {
            vec![Effect::Quit]
        } else {
            self.composer.clear();
            Vec::new()
        }
    }

    fn overlay_key(&mut self, key: Key) -> Vec<Effect> {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.tree.move_selection(false),
            KeyCode::Down | KeyCode::Char('j') => self.tree.move_selection(true),
            KeyCode::Enter => {
                self.overlay = false;
                if let Some(node) = self.tree.selected_id() {
                    return vec![Effect::SwitchTo { node }];
                }
            }
            KeyCode::Esc | KeyCode::Char('q' | 't' | 'c') => self.overlay = false,
            KeyCode::Char(_)
            | KeyCode::Tab
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => {}
        }
        Vec::new()
    }

    fn approval_key(&mut self, id: u64, key: Key) -> Vec<Effect> {
        let decide = |this: &mut State, allow: bool| {
            this.approval = None;
            this.wait = None;
            vec![Effect::Decide { id, allow }]
        };
        match key.code {
            KeyCode::Char('c') if key.mods.ctrl => vec![Effect::Interrupt],
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => decide(self, true),
            KeyCode::Char('n' | 'N') | KeyCode::Esc => decide(self, false),
            KeyCode::Char(_)
            | KeyCode::Tab
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => Vec::new(),
        }
    }

    fn on_key(&mut self, key: Key) -> Vec<Effect> {
        if self.overlay {
            return self.overlay_key(key);
        }
        if let Some(id) = self.approval.as_ref().map(|approval| approval.id) {
            return self.approval_key(id, key);
        }
        let ctrl = key.mods.ctrl;
        match key.code {
            KeyCode::Char('c') if ctrl => return self.ctrl_c(),
            KeyCode::Char('d') if ctrl && self.composer.is_empty() => return vec![Effect::Quit],
            KeyCode::Char('t') if ctrl => {
                if self.tree.is_empty() {
                    return vec![Effect::Bell];
                }
                self.tree.select_active();
                self.overlay = true;
                return Vec::new();
            }
            KeyCode::Char('y') if ctrl => {
                return if self.answer.is_empty() {
                    vec![Effect::Bell]
                } else {
                    vec![Effect::Copy {
                        text: self.answer.clone(),
                    }]
                };
            }
            KeyCode::Esc if self.is_running() => return vec![Effect::Interrupt],
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Esc => {}
        }
        match self.composer.on_key(key, self.cols) {
            Outcome::SubmitRequested => self.submit(),
            Outcome::Edited | Outcome::Ignored => Vec::new(),
        }
    }

    fn update(&mut self, msg: Msg) -> Vec<Effect> {
        let effects = match msg {
            Msg::Event(event) => {
                self.on_event(event);
                Vec::new()
            }
            Msg::Key(key) => self.on_key(key),
            Msg::Paste { text } => {
                if !self.overlay && self.approval.is_none() {
                    self.composer.insert(&text);
                }
                Vec::new()
            }
            Msg::Resize { cols, rows } => {
                self.cols = cols.max(1);
                self.rows = rows.max(1);
                Vec::new()
            }
            Msg::Tick { at } => {
                self.now = self.now.max(at);
                Vec::new()
            }
            Msg::Focus { focused } => {
                self.focused = focused;
                Vec::new()
            }
        };
        self.resettle();
        effects
    }
}

/// Applies one message and returns what the runtime must do about it.
pub fn reduce(state: &mut State, msg: Msg) -> Vec<Effect> {
    state.update(msg)
}

/// Takes the lines that became final since the last call, in order, for the presenter to write into the scrollback.
pub fn commit(state: &mut State) -> Vec<Line> {
    std::mem::take(&mut state.pending)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;
    use crate::event::{NodeId, Price, TreeNode, TreeSnapshot};
    use crate::msg::Mods;
    use crate::testutil::Lcg;
    use crate::view::view;

    fn state(cols: u16, rows: u16) -> State {
        State::new(Config {
            cols,
            rows,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
        })
    }

    fn event(state: &mut State, event: UiEvent) -> Vec<Effect> {
        reduce(state, Msg::Event(event))
    }

    fn type_text(state: &mut State, text: &str) {
        for c in text.chars() {
            reduce(state, Msg::Key(Key::char(c)));
        }
    }

    fn enter(state: &mut State) -> Vec<Effect> {
        reduce(state, Msg::Key(Key::plain(KeyCode::Enter)))
    }

    fn at(state: &mut State, ms: u64) {
        reduce(state, Msg::Tick { at: Mono(ms) });
    }

    fn screen(state: &State) -> (Vec<String>, crate::present::Frame) {
        let mut buf = Buffer::new(1, 1);
        let frame = view(state, &mut buf);
        ((0..frame.rows).map(|y| buf.row_text(y)).collect(), frame)
    }

    fn committed(state: &mut State) -> Vec<String> {
        commit(state).iter().map(Line::plain).collect()
    }

    fn delta(text: &str) -> UiEvent {
        UiEvent::TextDelta {
            text: text.to_owned(),
        }
    }

    #[test]
    fn a_closed_block_leaves_for_the_scrollback_and_the_open_one_stays_in_the_tail() {
        let mut s = state(40, 12);
        event(&mut s, delta("first paragraph\n\nsecond par"));
        assert_eq!(
            committed(&mut s),
            ["first paragraph"],
            "the block that ended is final"
        );
        let (rows, _) = screen(&s);
        assert_eq!(
            &rows[..2],
            ["", "second par"],
            "the open block is the top of the live region, after the blank row that will separate it in the scrollback"
        );
        event(&mut s, delta("agraph"));
        assert!(
            committed(&mut s).is_empty(),
            "more text in the open block commits nothing"
        );
        event(&mut s, UiEvent::TurnEnded);
        assert_eq!(
            committed(&mut s),
            ["", "second paragraph", ""],
            "the end of the turn commits the rest, then a blank row"
        );
    }

    #[test]
    fn typing_korean_puts_the_cursor_after_the_wide_characters() {
        let mut s = state(40, 12);
        type_text(&mut s, "한글a");
        let (rows, frame) = screen(&s);
        assert_eq!(
            rows.last().map(String::as_str),
            Some("› 한글a"),
            "the composer is the last row of the region"
        );
        assert_eq!(
            frame.cursor,
            Some((2 + 4 + 1, frame.rows - 1)),
            "two syllables and a letter put the cursor at column 7 of the last row"
        );
    }

    #[test]
    fn a_paste_is_one_edit_and_never_a_send() {
        let mut s = state(40, 12);
        let effects = reduce(
            &mut s,
            Msg::Paste {
                text: "line one\nline two\r\nline three".to_owned(),
            },
        );
        assert!(
            effects.is_empty(),
            "a paste has no effect on the outside: even with newlines it does not send"
        );
        let (rows, frame) = screen(&s);
        assert_eq!(
            &rows[rows.len() - 3..],
            ["› line one", "  line two", "  line three"],
            "three rows of composer"
        );
        assert_eq!(
            frame.cursor,
            Some((2 + 10, frame.rows - 1)),
            "the cursor is at the end of the pasted text"
        );
    }

    #[test]
    fn submit_echoes_the_prompt_and_starts_a_turn() {
        let mut s = state(40, 12);
        type_text(&mut s, "fix it");
        let effects = enter(&mut s);
        assert_eq!(
            effects,
            [Effect::Submit {
                text: "fix it".to_owned()
            }],
            "enter sends the text"
        );
        assert_eq!(
            committed(&mut s),
            ["› fix it", ""],
            "the prompt is echoed into the scrollback, then a blank row"
        );
        assert!(
            s.is_running(),
            "a turn is running as soon as the text is sent"
        );
        type_text(&mut s, "more");
        assert_eq!(
            enter(&mut s),
            [Effect::Bell],
            "enter while a turn runs does not send, and says so"
        );
        assert_eq!(
            screen(&s).0.last().map(String::as_str),
            Some("› more"),
            "the typed-ahead text stays in the composer"
        );
    }

    #[test]
    fn escape_and_control_c_interrupt_a_running_turn_and_leave_an_idle_one() {
        let mut s = state(40, 12);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [Effect::Quit],
            "control-c with nothing typed and nothing running leaves"
        );
        type_text(&mut s, "draft");
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            Vec::<Effect>::new(),
            "control-c with text typed clears it and does not leave"
        );
        assert_eq!(
            screen(&s).0.last().map(String::as_str),
            Some("›"),
            "the draft is gone (rows carry no trailing blanks)"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
            Vec::<Effect>::new(),
            "escape on an idle screen does nothing"
        );
        type_text(&mut s, "go");
        enter(&mut s);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
            [Effect::Interrupt],
            "escape asks the harness to stop the running turn"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [Effect::Interrupt],
            "so does control-c, which does not leave while a turn runs"
        );
    }

    #[test]
    fn waits_and_refusals_use_one_grammar() {
        let mut s = state(80, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        at(&mut s, 6_400);
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Engine {
                    reread: Tokens(14_000),
                },
                since: Mono(0),
            },
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r == "● waiting: engine re-reading 14k tokens (6s)"
                    || r.ends_with("waiting: engine re-reading 14k tokens (6s)")),
            "wait line: {rows:?}"
        );
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "context_full".to_owned(),
                next_step: "branch earlier or compact".to_owned(),
            },
        );
        assert!(!s.is_running(), "a refusal ends the turn");
        assert!(
            committed(&mut s)
                .iter()
                .any(|l| l == "refused: context_full — branch earlier or compact"),
            "and is written into the transcript in its grammar, where the person is already looking"
        );
        let (rows, _) = screen(&s);
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("working") || r.contains("waiting")),
            "the status line stops saying the turn is running: {rows:?}"
        );
    }

    #[test]
    fn an_approval_takes_the_keys_until_it_is_decided() {
        let mut s = state(60, 12);
        type_text(&mut s, "run");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 7,
                tool: "shell".to_owned(),
                summary: "cargo test".to_owned(),
            },
        );
        let (rows, frame) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.starts_with("? approve shell: cargo test")),
            "the card is in the region: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("waiting: approval (shell cargo test)")),
            "and the status line says what is awaited: {rows:?}"
        );
        assert_eq!(
            frame.cursor, None,
            "the composer has no cursor while a decision is pending"
        );
        assert!(
            reduce(&mut s, Msg::Key(Key::char('x'))).is_empty(),
            "other keys do nothing"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::char('y'))),
            [Effect::Decide { id: 7, allow: true }],
            "y allows"
        );
        assert!(s.approval.is_none(), "and the card goes away");
    }

    #[test]
    fn a_tool_runs_in_the_region_and_finishes_into_the_scrollback() {
        let mut s = state(60, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Running the tests."));
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: Some("cargo test".to_owned()),
            },
        );
        assert_eq!(
            committed(&mut s),
            ["Running the tests."],
            "text before a tool is final when the tool starts"
        );
        at(&mut s, 3_000);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.ends_with("shell cargo test (3s)")),
            "the running tool shows its command and elapsed time: {rows:?}"
        );
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 1,
                exit: Some(101),
            },
        );
        assert_eq!(
            committed(&mut s),
            ["✗ shell cargo test  exit 101  3s"],
            "a failed tool keeps its exit code"
        );
        event(&mut s, UiEvent::ToolFinished { id: 9, exit: None });
        assert_eq!(
            committed(&mut s),
            ["✗ tool #9  not seen starting"],
            "a finish for an unknown call is shown, not dropped"
        );
    }

    #[test]
    fn reasoning_shows_its_last_line_and_collapses_to_one() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "first thought\nsecond thought\nthird thou".to_owned(),
            },
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r == "· thinking: third thou"),
            "while it runs: the line being written: {rows:?}"
        );
        event(&mut s, delta("Answer."));
        assert_eq!(
            committed(&mut s),
            ["· thought: third thou (+2 more)"],
            "when the answer starts it collapses to its last line"
        );
    }

    #[test]
    fn a_turn_ends_with_the_reuse_meter() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Done."));
        event(
            &mut s,
            UiEvent::Usage {
                reused: Tokens(8_800),
                reread: Tokens(1_200),
                verdict: UiVerdict::Displaced {
                    why: "branch switch".to_owned(),
                },
            },
        );
        event(&mut s, UiEvent::TurnEnded);
        assert_eq!(
            committed(&mut s),
            [
                "Done.",
                "",
                "█████████░ 8.8k reused · 1.2k re-read (branch switch)",
                ""
            ][..],
            "the answer, a blank, the meter, a blank"
        );
        assert!(!s.is_running(), "and the turn is over");
    }

    #[test]
    fn the_tree_overlay_switches_by_effect() {
        let mut s = state(50, 10);
        let node = |id, parent: Option<u64>, label: &str| TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn: 1,
            price: Price::default(),
        };
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('t'))),
            [Effect::Bell],
            "no tree yet: the key says so"
        );
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: TreeSnapshot {
                    nodes: vec![
                        node(1, None, "start"),
                        node(2, Some(1), "plan"),
                        node(3, Some(1), "alt"),
                    ],
                    active: NodeId(2),
                },
            },
        );
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Tokens(4_000),
            },
        );
        assert!(
            committed(&mut s)
                .first()
                .is_some_and(|l| l.starts_with("──┬── forked from turn 1")),
            "the fork rule goes to the scrollback"
        );
        assert!(
            screen(&s).0.iter().any(|r| r.ends_with("start › plan")),
            "the breadcrumb is on the status line"
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        let (rows, frame) = screen(&s);
        assert!(
            frame.overlay && frame.rows == 10 && frame.cursor.is_none(),
            "the overlay is the whole screen"
        );
        assert!(
            rows.iter().any(|r| r.contains("alt")),
            "and it lists the nodes: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Down)));
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::SwitchTo { node: NodeId(3) }],
            "enter asks the core to switch to the selected node"
        );
        assert!(!s.overlay, "and closes the overlay");
    }

    #[test]
    fn ticks_are_asked_for_only_while_something_moves() {
        let mut s = state(40, 12);
        assert_eq!(s.tick_interval(), None, "an idle UI needs no clock");
        type_text(&mut s, "q");
        enter(&mut s);
        assert_eq!(
            s.tick_interval(),
            Some(80),
            "a running turn animates the ember every 80 ms"
        );
        reduce(&mut s, Msg::Focus { focused: false });
        assert_eq!(
            s.tick_interval(),
            Some(1000),
            "an unfocused window only needs the elapsed counter"
        );
        let mut calm = State::new(Config {
            cols: 40,
            rows: 12,
            theme: Theme::Light,
            depth: Depth::Ansi16,
            motion: Motion::Reduced,
        });
        type_text(&mut calm, "q");
        enter(&mut calm);
        assert_eq!(
            calm.tick_interval(),
            Some(1000),
            "reduced motion: once a second"
        );
    }

    #[test]
    fn one_clock_drives_every_elapsed_counter() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: None,
            },
        );
        at(&mut s, 65_000);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.ends_with("shell (1m05s)")),
            "tool: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.ends_with("working (1m05s)")),
            "turn: {rows:?}"
        );
        at(&mut s, 1_000);
        let (again, _) = screen(&s);
        assert_eq!(
            rows, again,
            "a tick from the past does not move the clock back"
        );
    }

    #[test]
    fn a_tiny_terminal_keeps_the_composer_and_the_status_line() {
        let mut s = state(20, 3);
        type_text(&mut s, "q");
        enter(&mut s);
        type_text(&mut s, "a long line of typed text that wraps");
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "thinking hard about it".to_owned(),
            },
        );
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: Some("cargo test --workspace".to_owned()),
            },
        );
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 2,
                tool: "shell".to_owned(),
                summary: "rm -rf target".to_owned(),
            },
        );
        let (rows, frame) = screen(&s);
        assert!(
            frame.rows <= 3,
            "the region never exceeds the terminal: {}",
            frame.rows
        );
        assert!(
            rows.last()
                .is_some_and(|r| r.starts_with("  ") || r.starts_with("› ")),
            "the last row is the composer: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("? shell")),
            "the approval card shrinks to one row but stays: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("approval (0s)")),
            "and the status line still says what is awaited, with its counter: {rows:?}"
        );
    }

    fn random_msg(rng: &mut Lcg) -> Msg {
        let words = [
            "alpha",
            "한글",
            "beta gamma",
            "e\u{301}",
            "```",
            "- x",
            "**b**",
            "a\nb",
            "\n\n",
            "`c`",
            "0123456789",
        ];
        let word = |rng: &mut Lcg| {
            words
                .get(rng.below(words.len()))
                .copied()
                .unwrap_or("x")
                .to_owned()
        };
        match rng.below(16) {
            0..=2 => Msg::Event(UiEvent::TextDelta { text: word(rng) }),
            3 => Msg::Event(UiEvent::ReasoningDelta { text: word(rng) }),
            4 => Msg::Event(UiEvent::ToolStarted {
                id: rng.below(3) as u64,
                name: "shell".to_owned(),
                command: Some(word(rng)),
            }),
            5 => Msg::Event(UiEvent::ToolFinished {
                id: rng.below(3) as u64,
                exit: Some(0),
            }),
            6 => Msg::Event(UiEvent::ApprovalRequested {
                id: 1,
                tool: "t".to_owned(),
                summary: word(rng),
            }),
            7 => Msg::Event(UiEvent::TurnEnded),
            8 => Msg::Event(UiEvent::Wait {
                kind: WaitKind::FirstToken,
                since: Mono(0),
            }),
            9 => Msg::Key(Key::char(word(rng).chars().next().unwrap_or('x'))),
            10 => Msg::Key(Key {
                code: KeyCode::Enter,
                mods: Mods {
                    shift: rng.below(2) == 0,
                    ctrl: false,
                    alt: false,
                },
            }),
            11 => Msg::Paste { text: word(rng) },
            12 => Msg::Resize {
                cols: u16::try_from(1 + rng.below(40)).unwrap_or(1),
                rows: u16::try_from(1 + rng.below(14)).unwrap_or(1),
            },
            13 => Msg::Tick {
                at: Mono(rng.below(100_000) as u64),
            },
            14 => Msg::Key(Key::plain(KeyCode::Backspace)),
            _ => Msg::Event(UiEvent::Refusal {
                reason: word(rng),
                next_step: word(rng),
            }),
        }
    }

    #[test]
    fn whatever_arrives_the_region_fits_the_terminal() {
        for seed in 1..=60u64 {
            let mut rng = Lcg(seed);
            let mut s = state(24, 8);
            for step in 0..150 {
                reduce(&mut s, random_msg(&mut rng));
                let (rows, frame) = screen(&s);
                assert!(
                    frame.rows <= s.rows,
                    "seed {seed} step {step}: region {} rows in a {} row terminal",
                    frame.rows,
                    s.rows
                );
                if let Some((x, y)) = frame.cursor {
                    assert!(
                        x < s.cols && y < frame.rows,
                        "seed {seed} step {step}: cursor ({x},{y}) outside the region {}x{}",
                        s.cols,
                        frame.rows
                    );
                }
                assert!(
                    rows.iter()
                        .all(|r| crate::width::display_width(r) <= s.cols),
                    "seed {seed} step {step}: a row is wider than the terminal: {rows:?}"
                );
            }
        }
    }
}
