//! The state of the UI and the one function that changes it.
//!
//! `reduce(&mut State, Msg) -> Vec<Effect>` reads no clock and does no I/O: time is whatever the latest
//! [`Msg::Tick`] said, so a recorded log of messages gives the same state and the same frames every time. Lines that
//! became final while reducing wait in the state until [`commit`] hands them to the presenter, which writes each once
//! into the terminal's scrollback.

use crate::approval::Approval;
use crate::approval::{whole_max_top, whole_page};
use crate::cards::{
    ForkNote, MoveRead, SPLASH_COLS, Took, ToolEnd, fork_rows, header, move_read_row, prompt_echo,
    reasoning_done, refusal_rows, resume_card, splash, stopped_line, switched_line, tool_done,
};
use crate::composer::{Composer, Outcome};
use crate::event::{
    Mono, NodeId, Price, Stop, Tokens, ToolOutcome, TreeSnapshot, UiEvent, UiVerdict, WaitKind,
};
use crate::meter::meter_rows;
use crate::msg::{Decision, Effect, Key, KeyCode, Msg};
use crate::sessions::SessionsModel;
use crate::settle::{Settle, Settling};
use crate::status::{Motion, TICK_MS};
use crate::stream::{Layout, Stream};
use crate::style::{Depth, Palette, Theme};
use crate::text::Line;
use crate::tree::TreeModel;
use crate::view::{needed, plan};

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

/// Reasoning in progress: only its last line is ever shown.
#[derive(Debug)]
pub(crate) struct Reasoning {
    /// When the first of it arrived.
    pub(crate) since: Mono,
    /// The line being written.
    pub(crate) current: String,
    /// Lines that ended with content.
    pub(crate) done: usize,
    /// The last of those.
    pub(crate) last_done: String,
}

const REASONING_LINE_CAP: usize = 4096;

impl Reasoning {
    fn new(since: Mono) -> Reasoning {
        Reasoning {
            since,
            current: String::new(),
            done: 0,
            last_done: String::new(),
        }
    }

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

/// A full-screen overlay on the alternate screen.
#[derive(Debug)]
pub(crate) enum Overlay {
    /// The conversation tree with prices.
    Tree,
    /// The saved sessions.
    Sessions(SessionsModel),
    /// The waiting tool call shown whole, scrolled to body row `top`.
    Whole { top: usize },
}

/// The person is editing the message that opened an earlier turn; sending it makes a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Editing {
    /// The node whose prompt is being edited.
    pub(crate) node: NodeId,
    /// The turn the new branch starts after (the node's parent's turn; 0 at the root).
    pub(crate) from_turn: u32,
    /// Tokens the new branch shares with the old path; `None` when no count covers the parent.
    pub(crate) shares: Option<Tokens>,
    /// What moving to the branch point costs.
    pub(crate) price: Price,
}

/// What the transcript's last committed piece was, for the blank row between prose and cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    /// Anything that brings its own spacing (a prompt, a meter, a card that ends with a blank).
    Spaced,
    /// The model's prose.
    Prose,
    /// A one-row card: a tool, a thought.
    Card,
}

/// Ticks a breadcrumb glows after the conversation moves to another node.
pub(crate) const CRUMB_GLOW_TICKS: u64 = 12;

/// One request's reuse counts and how they compare with the floor (`None`: no floor to compare with).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reuse {
    pub(crate) reused: Tokens,
    pub(crate) reread: Tokens,
    pub(crate) verdict: Option<UiVerdict>,
}

/// Everything the UI knows.
#[derive(Debug)]
pub struct State {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// Rows the live region holds, from the transcript's end down: the whole screen at first, so the composer sits
    /// on the terminal's last rows from the first frame. Committed lines take rows from it and nothing else does, so
    /// the composer never rides up when a card closes; what the region does not need is blank, above the status rule.
    pub(crate) held: u16,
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
    usage: Option<Reuse>,
    /// Requests the running turn has reported usage for.
    requests: u32,
    /// What the running turn's first request re-read after a move, for the row under its meter; the turn's end (its
    /// meter, or a refusal row) always takes it.
    read: Option<MoveRead>,
    /// Messages sent while a turn ran, in order: each goes when the turn before it ends.
    pub(crate) queued: Vec<String>,
    /// The served model, from the header, for the status line.
    pub(crate) model: Option<String>,
    /// How much of the context window is in use, and the window when known.
    pub(crate) context: Option<(Tokens, Option<Tokens>)>,
    /// The session's title, when the core names it, for the status line.
    pub(crate) title: Option<String>,
    /// The last turn's reuse, for the gauge under the composer.
    pub(crate) last_usage: Option<Reuse>,
    answer: String,
    pub(crate) composer: Composer,
    pub(crate) tree: TreeModel,
    pub(crate) overlay: Option<Overlay>,
    pub(crate) settle: Option<Settle>,
    pub(crate) editing: Option<Editing>,
    /// When the person asked the running turn to stop.
    pub(crate) stopping: Option<Mono>,
    /// When the conversation last moved to another node (the breadcrumb glows).
    pub(crate) moved_at: Option<Mono>,
    /// The turn of a fork rule this UI drew for an edit; the core's fork event for it draws nothing more.
    fork_drawn: Option<u32>,
    last: Last,
    pending: Vec<Line>,
}

impl State {
    /// A fresh state for a terminal of the configured size.
    #[must_use]
    pub fn new(config: Config) -> State {
        State {
            cols: config.cols.max(1),
            rows: config.rows.max(1),
            held: config.rows.max(1),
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
            requests: 0,
            read: None,
            queued: Vec::new(),
            model: None,
            context: None,
            title: None,
            last_usage: None,
            answer: String::new(),
            composer: Composer::default(),
            tree: TreeModel::default(),
            overlay: None,
            settle: None,
            editing: None,
            stopping: None,
            moved_at: None,
            fork_drawn: None,
            last: Last::Spaced,
            pending: Vec::new(),
        }
    }

    /// Lets go of the rows the live region holds beyond what it shows, so the last frame ends right under the
    /// transcript and the shell's prompt follows it.
    ///
    /// Until then the region reaches from the transcript's end to the terminal's last row: it starts as the whole
    /// screen, a committed line takes one row from it, and a taller terminal gives it the new rows.
    pub fn release(&mut self) {
        self.held = 0;
    }

    /// Whether a turn is running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Running { .. })
    }

    /// The breadcrumb's glow at this instant: a step of the heat scale, `None` once it has cooled to the ember.
    pub(crate) fn crumb_heat(&self) -> Option<u8> {
        let moved = self.moved_at?;
        let ticks = self.now.since(moved) / TICK_MS;
        (self.motion == Motion::Full && ticks < CRUMB_GLOW_TICKS).then(|| {
            let left = CRUMB_GLOW_TICKS - ticks;
            u8::try_from(4 + (left * 3).div_ceil(CRUMB_GLOW_TICKS))
                .unwrap_or(6)
                .min(6)
        })
    }

    fn animating(&self) -> bool {
        self.settle.is_some() || self.crumb_heat().is_some()
    }

    /// Milliseconds until the runtime should send the next [`Msg::Tick`], or `None` when nothing on screen changes with
    /// time. The ember moves every tick and so do the animations; with reduced motion, or in a window that lost focus,
    /// only the elapsed counters change and once a second is enough. An overlay does not move.
    #[must_use]
    pub fn tick_interval(&self) -> Option<u64> {
        // A waiting card arms on the clock (`ARM_MS`): until it has, the clock runs at the tick whatever the motion,
        // the focus or an open whole view, or its keys would stay dead.
        if self
            .approval
            .as_ref()
            .is_some_and(|approval| !approval.armed(self.now))
        {
            return Some(TICK_MS);
        }
        if self.overlay.is_some() || !(self.is_running() || self.animating()) {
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

    /// Lines that are final: whatever is settling goes first, in its end state, so the transcript's order never
    /// depends on how long an animation ran.
    fn push_lines(&mut self, lines: impl IntoIterator<Item = Line>) {
        self.commit_settle();
        self.pending.extend(lines);
    }

    fn commit_settle(&mut self) {
        if let Some(settle) = self.settle.take() {
            let rows = settle.rows(None, self.cols, self.palette);
            self.pending.extend(rows);
        }
    }

    /// Starts an animation that ends in final lines; with reduced motion the end state is final at once.
    fn settle(&mut self, what: Settling) {
        self.commit_settle();
        let settle = Settle {
            what,
            since: self.now,
        };
        if self.motion == Motion::Full {
            self.settle = Some(settle);
        } else {
            self.pending
                .extend(settle.rows(None, self.cols, self.palette));
        }
    }

    /// Re-fits the open block of the streaming message to the room the screen has now.
    fn resettle(&mut self) {
        let layout = self.stream_layout();
        let lines = self.stream.relayout(layout);
        if !lines.is_empty() {
            self.push_lines(lines);
        }
    }

    fn flush_stream(&mut self) {
        let layout = self.stream_layout();
        let lines = self.stream.finish(layout);
        self.push_lines(lines);
    }

    /// Ends the prose so a card can follow it, with a blank row between the two.
    fn card_follows(&mut self) {
        self.flush_reasoning();
        self.flush_stream();
        if self.last == Last::Prose {
            self.push_lines([Line::new()]);
        }
        self.last = Last::Card;
    }

    /// Commits one-row cards; prose after them starts below a blank row.
    fn push_cards(&mut self, lines: impl IntoIterator<Item = Line>) {
        if self.last == Last::Prose {
            self.flush_stream();
            self.push_lines([Line::new()]);
        }
        self.push_lines(lines);
        self.last = Last::Card;
    }

    /// Commits lines that bring their own spacing.
    fn push_spaced(&mut self, lines: impl IntoIterator<Item = Line>) {
        self.push_lines(lines);
        self.last = Last::Spaced;
    }

    fn flush_reasoning(&mut self) {
        if let Some(reasoning) = self.reasoning.take() {
            let shown = reasoning.shown();
            if !shown.is_empty() {
                let took = self.now.since(reasoning.since);
                let line = reasoning_done(shown, reasoning.lines(), took, self.cols, self.palette);
                self.push_cards([line]);
            }
        }
    }

    fn ensure_running(&mut self) {
        if !self.is_running() {
            self.phase = Phase::Running { since: self.now };
            self.usage = None;
            self.requests = 0;
            self.answer.clear();
        }
    }

    /// The model produced something: a wait for the first token, the engine or a retry is over.
    fn output_arrived(&mut self) {
        if matches!(
            self.wait,
            Some((
                WaitKind::FirstToken | WaitKind::Engine { .. } | WaitKind::Retry { .. },
                _
            ))
        ) {
            self.wait = None;
        }
    }

    /// Whether an overlay or a waiting tool call holds the keys: the host's key router sends keys to the UI first
    /// while this is true.
    #[must_use]
    pub fn holds_keys(&self) -> bool {
        self.overlay.is_some() || self.approval.is_some()
    }

    /// The node the tree overlay has selected, while the tree overlay is open: a host that adds a key of its own to
    /// the tree (a retry) reads which node it names here, and never feeds the UI a key to find out.
    #[must_use]
    pub fn tree_selection(&self) -> Option<NodeId> {
        match self.overlay {
            Some(Overlay::Tree) => self.tree.selected_id(),
            Some(Overlay::Sessions(_) | Overlay::Whole { .. }) | None => None,
        }
    }

    /// Whether the run's indicator is the lit ember: one ember on screen, so not while a running tool, the thinking
    /// row or the streaming tail's cursor carries it. Between requests, when none of them does, it is lit again.
    pub(crate) fn working_lit(&self) -> bool {
        self.tools.is_empty() && self.reasoning.is_none() && self.stream.shown().is_empty()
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
                &ToolEnd::Outcome(ToolOutcome::Interrupted),
                Took::Clock(took),
                self.cols,
                self.palette,
            );
            self.push_cards([line]);
        }
    }

    fn tool_finished(&mut self, id: u64, outcome: ToolOutcome, took_ms: Option<u64>) {
        let started = self.tools.iter().position(|tool| tool.id == id);
        let ran = !matches!(outcome, ToolOutcome::Rejected | ToolOutcome::NotRun);
        let line = if let Some(index) = started {
            let tool = self.tools.remove(index);
            let time = match took_ms {
                _ if !ran => Took::None,
                Some(ms) => Took::Measured(ms),
                None => Took::Clock(self.since_ms(tool.since)),
            };
            let end = ToolEnd::Outcome(outcome);
            let command = tool.command.as_deref();
            tool_done(&tool.name, command, &end, time, self.cols, self.palette)
        } else {
            let name = format!("tool #{id}");
            tool_done(
                &name,
                None,
                &ToolEnd::Unknown,
                Took::None,
                self.cols,
                self.palette,
            )
        };
        self.wait = None;
        self.push_cards([line]);
    }

    /// The tool call is no longer waiting: its card goes, and its whole view with it.
    fn drop_approval(&mut self) {
        self.approval = None;
        if matches!(self.overlay, Some(Overlay::Whole { .. })) {
            self.overlay = None;
        }
    }

    /// A refusal ends the turn: the transcript gets it in its grammar, wrapped, where the person is already looking.
    /// Messages queued behind the turn go back to the composer, never sent into a refusal.
    fn refused(&mut self, reason: &str, next_step: &str) {
        self.flush_reasoning();
        self.flush_stream();
        self.finish_tools();
        // A move's first request that reported before the refusal: its row stands above it, as it would under a meter.
        let mut lines: Vec<Line> = self
            .read
            .take()
            .map(|read| move_read_row(read, self.cols, self.palette))
            .into_iter()
            .collect();
        lines.extend(refusal_rows(reason, next_step, self.cols, self.palette));
        lines.push(Line::new());
        self.push_spaced(lines);
        self.phase = Phase::Idle;
        self.drop_approval();
        self.wait = None;
        self.usage = None;
        self.stopping = None;
        self.fork_drawn = None;
        self.return_queue();
    }

    /// Messages queued behind a run that did not end on its own go back to the composer, in order, before any draft.
    fn return_queue(&mut self) {
        if self.queued.is_empty() {
            return;
        }
        let mut text = std::mem::take(&mut self.queued).join("\n");
        if let Some(draft) = self.composer.take_submit() {
            text.push('\n');
            text.push_str(&draft);
        }
        self.composer.insert(&text);
    }

    fn turn_ended(&mut self, stop: &Stop) {
        if let Phase::Running { since } = self.phase {
            self.flush_reasoning();
            self.flush_stream();
            self.finish_tools();
            let cut = match stop {
                Stop::Done => None,
                Stop::Cancelled => Some(None),
                Stop::Cut { why } => Some(Some(why.as_str())),
            };
            if let Some(cut) = cut {
                let partial = !self.answer.is_empty();
                let after = self.since_ms(since);
                let line = stopped_line(after, cut, partial, self.cols, self.palette);
                // A blank row between the partial answer's prose and the mark, as before any card.
                self.push_cards([line]);
            }
            self.last = Last::Spaced;
            // One meter per run, after the answer: the last request's counts, and how many requests there were.
            if let Some(reuse) = self.usage.take() {
                self.last_usage = Some(reuse.clone());
                let read = self.read.take();
                self.settle(Settling::Meter {
                    reused: reuse.reused,
                    reread: reuse.reread,
                    verdict: reuse.verdict,
                    requests: self.requests,
                    read,
                });
            } else if let Some(read) = self.read.take() {
                // No meter (the last request came without counts): the move's row stands alone, spaced as a meter.
                let row = move_read_row(read, self.cols, self.palette);
                self.push_lines([Line::new(), row, Line::new()]);
            } else if self.pending.last().is_some_and(|line| !line.is_empty()) {
                self.push_lines([Line::new()]);
            }
        }
        self.phase = Phase::Idle;
        self.drop_approval();
        self.wait = None;
        self.stopping = None;
        // A fork the core never confirmed must not swallow the next one from the same turn.
        self.fork_drawn = None;
    }

    /// A new tree from the core. A turn that steps forward is no move; a branch or a switch is, and the breadcrumb says
    /// so.
    fn tree_changed(&mut self, tree: TreeSnapshot) {
        let old = self.tree.active();
        // An edit's branch was drawn, glow and all, when it was sent: the tree read after it is no second move.
        let drawn = self.tree.is_ahead();
        let stepped = tree
            .nodes
            .iter()
            .find(|node| node.id == tree.active)
            .is_some_and(|node| node.parent == Some(old));
        if !self.tree.is_empty() && tree.active != old && !stepped && !drawn {
            self.moved_at = Some(self.now);
            // A move to a node that was already there is a switch; a new one is a branch, and its fork
            // rule says so.
            if let Some(to) = self.tree.node(tree.active) {
                let line = switched_line(to.turn, &to.label, to.price, self.cols, self.palette);
                self.push_spaced([line, Line::new()]);
            }
        }
        self.tree.set(tree);
    }

    /// One request's counts. A running turn keeps the last and counts them, for the one meter at its end; outside
    /// a turn the meter is drawn at once. Without counts there is nothing to draw; the request still counts.
    fn usage_reported(
        &mut self,
        reused: Option<Tokens>,
        reread: Option<Tokens>,
        verdict: Option<UiVerdict>,
    ) {
        let reuse = reused.zip(reread).map(|(reused, reread)| Reuse {
            reused,
            reread,
            verdict,
        });
        if self.is_running() {
            self.requests += 1;
            self.usage = reuse;
        } else if let Some(reuse) = reuse {
            let verdict = reuse.verdict.as_ref();
            let mut lines = meter_rows(
                reuse.reused,
                reuse.reread,
                verdict,
                1,
                self.cols,
                self.palette,
            );
            lines.push(Line::new());
            self.last_usage = Some(reuse);
            self.push_spaced(lines);
        }
    }

    /// What a move's first request re-read: a running turn holds it for the row under its meter; outside a turn the
    /// row is drawn at once.
    fn move_read(&mut self, read: MoveRead) {
        if self.is_running() {
            self.read = Some(read);
        } else {
            let row = move_read_row(read, self.cols, self.palette);
            self.push_spaced([row, Line::new()]);
        }
    }

    /// Another session: nothing of this one's tree, gauge or edit carries over, and its first tree is no move.
    fn resumed(&mut self, mut card: Vec<Line>) {
        self.tree = TreeModel::default();
        self.last_usage = None;
        self.context = None;
        self.title = None;
        self.fork_drawn = None;
        self.editing = None;
        self.moved_at = None;
        card.push(Line::new());
        self.push_spaced(card);
    }

    /// The run ended: its marks and meter, then the queue. A run the person stopped returns the queue to the
    /// composer; any other end sends its next message, as if the person pressed Enter.
    fn run_ended(&mut self, stop: &Stop) -> Vec<Effect> {
        self.turn_ended(stop);
        if *stop == Stop::Cancelled {
            self.return_queue();
        } else if !self.queued.is_empty() {
            let text = self.queued.remove(0);
            return vec![self.send(&text, None)];
        }
        Vec::new()
    }

    /// A message of the person's, restored into the transcript below whatever streamed before it.
    fn restore_message(&mut self, text: &str) {
        self.flush_reasoning();
        self.flush_stream();
        let mut lines = prompt_echo(text, self.cols, self.palette);
        lines.push(Line::new());
        self.push_spaced(lines);
    }

    /// Writes the session's opening: the drawing, or on a narrow terminal the one-row header. It does not move, so
    /// it is final at once.
    fn open(&mut self, model: &str, engine: &str, folder: &str) {
        self.commit_settle();
        let rows = if self.cols >= SPLASH_COLS {
            splash(model, engine, folder, self.cols, self.palette)
        } else {
            vec![
                header(model, engine, folder, self.cols, self.palette),
                Line::new(),
            ]
        };
        self.pending.extend(rows);
    }

    fn on_event(&mut self, event: UiEvent) -> Vec<Effect> {
        match event {
            UiEvent::Opened {
                model,
                engine,
                folder,
            } => {
                self.model = Some(model.clone());
                self.open(&model, &engine, &folder);
            }
            UiEvent::SessionsListed { sessions } => {
                self.overlay = Some(Overlay::Sessions(SessionsModel::new(sessions)));
            }
            UiEvent::TurnStarted => {
                self.ensure_running();
            }
            UiEvent::TextDelta { text } => {
                self.ensure_running();
                self.flush_reasoning();
                self.output_arrived();
                if self.last == Last::Card {
                    self.push_lines([Line::new()]);
                }
                self.last = Last::Prose;
                self.answer.push_str(&text);
                let layout = self.stream_layout();
                let lines = self.stream.push(&text, layout);
                if !lines.is_empty() {
                    self.push_lines(lines);
                }
            }
            UiEvent::ReasoningDelta { text } => {
                self.ensure_running();
                self.output_arrived();
                let now = self.now;
                self.reasoning
                    .get_or_insert_with(|| Reasoning::new(now))
                    .push(&text);
            }
            UiEvent::ToolStarted { id, name, command } => {
                self.ensure_running();
                self.output_arrived();
                self.card_follows();
                self.tools.push(RunningTool {
                    id,
                    name,
                    command,
                    since: self.now,
                });
            }
            UiEvent::ToolFinished {
                id,
                outcome,
                took_ms,
            } => self.tool_finished(id, outcome, took_ms),
            UiEvent::ApprovalRequested {
                id,
                tool,
                ask,
                always,
            } => {
                self.ensure_running();
                self.card_follows();
                self.approval = Some(Approval {
                    id,
                    tool,
                    ask,
                    always,
                    since: self.now,
                    selected: Decision::AllowOnce,
                });
            }
            UiEvent::Wait { kind, since } => self.wait = Some((kind, since)),
            UiEvent::WaitEnded => self.wait = None,
            UiEvent::Refusal { reason, next_step } => self.refused(&reason, &next_step),
            UiEvent::Usage {
                reused,
                reread,
                verdict,
            } => self.usage_reported(reused, reread, verdict),
            UiEvent::MoveRead {
                what,
                reread,
                quoted,
            } => self.move_read(MoveRead {
                what,
                reread,
                quoted,
            }),
            UiEvent::Context { used, window } => self.context = Some((used, window)),
            UiEvent::SessionTitled { title } => self.title = Some(title),
            UiEvent::Forked {
                from_turn,
                kept_tokens,
            } => {
                if self.fork_drawn.take() != Some(from_turn) {
                    let note = ForkNote::Kept(kept_tokens);
                    let lines = fork_rows(from_turn, note, self.cols, self.palette);
                    self.push_spaced(lines);
                }
            }
            UiEvent::TreeChanged { tree } => self.tree_changed(tree),
            UiEvent::Resumed {
                turns,
                warm,
                will_reread,
                seconds,
            } => {
                let card = resume_card(turns, warm, will_reread, seconds, self.cols, self.palette);
                self.resumed(card);
            }
            UiEvent::TurnEnded { stop } => return self.run_ended(&stop),
            UiEvent::UserMessage { text } => self.restore_message(&text),
        }
        Vec::new()
    }

    fn submit(&mut self) -> Vec<Effect> {
        let Some(text) = self.composer.take_submit() else {
            return Vec::new();
        };
        if self.is_running() {
            // Queued, in view under the composer; it goes when the turn ends.
            self.queued.push(text);
            return Vec::new();
        }
        let edit = self.editing.take();
        vec![self.send(&text, edit)]
    }

    /// Echoes a message into the transcript, starts its turn and says what to send: a message, or an edit as a
    /// branch of an earlier turn.
    fn send(&mut self, text: &str, edit: Option<Editing>) -> Effect {
        let mut lines = Vec::new();
        let effect = if let Some(editing) = edit {
            let note = ForkNote::Shares(editing.shares);
            lines.extend(fork_rows(editing.from_turn, note, self.cols, self.palette));
            self.fork_drawn = Some(editing.from_turn);
            // The conversation is on the new branch from here: the breadcrumb says so now, glowing for the move, and
            // the tree read after the run takes over.
            self.tree.follow_edit(editing.node, text);
            self.moved_at = Some(self.now);
            Effect::Edit {
                node: editing.node,
                text: text.to_owned(),
            }
        } else {
            Effect::Submit {
                text: text.to_owned(),
            }
        };
        lines.extend(prompt_echo(text, self.cols, self.palette));
        lines.push(Line::new());
        self.push_spaced(lines);
        self.phase = Phase::Running { since: self.now };
        self.usage = None;
        self.requests = 0;
        self.answer.clear();
        effect
    }

    fn ctrl_c(&mut self) -> Vec<Effect> {
        if self.is_running() {
            self.interrupt()
        } else if self.composer.is_empty() && self.editing.is_none() {
            vec![Effect::Quit]
        } else {
            self.composer.clear();
            self.editing = None;
            Vec::new()
        }
    }

    /// Asks the running turn to stop; the status line says so until the turn ends.
    fn interrupt(&mut self) -> Vec<Effect> {
        self.stopping.get_or_insert(self.now);
        vec![Effect::Interrupt]
    }

    /// Starts editing the prompt of the overlay's selected node, when it has one.
    fn edit_selected(&mut self) -> Vec<Effect> {
        let Some(node) = self.tree.selected_node() else {
            return vec![Effect::Bell];
        };
        let Some(prompt) = node.prompt.clone() else {
            return vec![Effect::Bell];
        };
        let parent = self.tree.parent_of(node);
        let editing = Editing {
            node: node.id,
            from_turn: parent.map_or(0, |parent| parent.turn),
            shares: parent.map_or(Some(Tokens(0)), |parent| parent.tokens),
            // Branching from the very start shares nothing, so there is nothing to re-read.
            price: parent.map_or(
                Price {
                    reread: Some(Tokens(0)),
                    seconds: None,
                },
                |parent| parent.price,
            ),
        };
        self.overlay = None;
        self.editing = Some(editing);
        self.composer.clear();
        self.composer.insert(&prompt);
        Vec::new()
    }

    fn overlay_key(&mut self, key: Key) -> Vec<Effect> {
        let close = matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
            || (key.mods.ctrl && matches!(key.code, KeyCode::Char('c' | 't' | 'o')));
        if close {
            self.overlay = None;
            return Vec::new();
        }
        let (up, down) = (
            matches!(key.code, KeyCode::Up | KeyCode::Char('k')),
            matches!(key.code, KeyCode::Down | KeyCode::Char('j')),
        );
        match &mut self.overlay {
            Some(Overlay::Tree) => {
                if up || down {
                    self.tree.move_selection(down);
                } else if key.code == KeyCode::Enter {
                    self.overlay = None;
                    if let Some(node) = self.tree.selected_id() {
                        return vec![Effect::SwitchTo { node }];
                    }
                } else if key.code == KeyCode::Char('e') && !self.is_running() {
                    return self.edit_selected();
                }
            }
            Some(Overlay::Whole { top }) => {
                let Some(approval) = self.approval.as_ref() else {
                    self.overlay = None;
                    return Vec::new();
                };
                let max = whole_max_top(approval, self.cols, self.rows, self.palette);
                let page = whole_page(self.rows);
                *top = match key.code {
                    KeyCode::PageUp => top.saturating_sub(page),
                    KeyCode::PageDown => *top + page,
                    KeyCode::Home => 0,
                    KeyCode::End => max,
                    _ if up => top.saturating_sub(1),
                    _ if down => *top + 1,
                    KeyCode::Char('v' | 'V') => {
                        self.overlay = None;
                        return Vec::new();
                    }
                    KeyCode::Char(_)
                    | KeyCode::Enter
                    | KeyCode::Tab
                    | KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Backspace
                    | KeyCode::Delete
                    | KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Esc => {
                        // The card's keys decide from here too, and a decision closes the view.
                        let effects = self.approval_key(key);
                        if self.approval.is_none() {
                            self.overlay = None;
                        }
                        return effects;
                    }
                }
                .min(max);
            }
            Some(Overlay::Sessions(list)) => {
                if up || down {
                    list.move_selection(down);
                } else if key.code == KeyCode::Enter {
                    let chosen = list.selected_id();
                    self.overlay = None;
                    if let Some(session) = chosen {
                        return vec![Effect::Resume { session }];
                    }
                }
            }
            None => {}
        }
        Vec::new()
    }

    fn approval_key(&mut self, key: Key) -> Vec<Effect> {
        let Some(approval) = self.approval.as_mut() else {
            return Vec::new();
        };
        let offers_always = approval.always.is_some();
        let armed = approval.armed(self.now);
        let decision = match key.code {
            KeyCode::Char('c') if key.mods.ctrl => return self.interrupt(),
            KeyCode::Char('y' | 'Y' | 'a' | 'A' | 'n' | 'N') | KeyCode::Enter if !armed => {
                return Vec::new();
            }
            KeyCode::Char('y' | 'Y') => Decision::AllowOnce,
            KeyCode::Char('a' | 'A') if offers_always => Decision::AllowAlways,
            KeyCode::Char('n' | 'N') | KeyCode::Esc => Decision::Reject,
            KeyCode::Enter => approval.selected,
            KeyCode::Char('v' | 'V') => {
                self.overlay = Some(Overlay::Whole { top: 0 });
                return Vec::new();
            }
            KeyCode::Left => {
                approval.step(false);
                return Vec::new();
            }
            KeyCode::Right | KeyCode::Tab => {
                approval.step(true);
                return Vec::new();
            }
            KeyCode::Char(_)
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => return Vec::new(),
        };
        let id = approval.id;
        self.drop_approval();
        self.wait = None;
        vec![Effect::Decide { id, decision }]
    }

    fn on_key(&mut self, key: Key) -> Vec<Effect> {
        if self.overlay.is_some() {
            return self.overlay_key(key);
        }
        if self.approval.is_some() {
            return self.approval_key(key);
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
                self.overlay = Some(Overlay::Tree);
                return Vec::new();
            }
            KeyCode::Char('o') if ctrl => {
                return if self.is_running() {
                    vec![Effect::Bell]
                } else {
                    vec![Effect::ListSessions]
                };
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
            KeyCode::Esc if self.is_running() => return self.interrupt(),
            // Up on an empty composer takes the last queued message back to edit it.
            KeyCode::Up if self.composer.is_empty() && !self.queued.is_empty() => {
                if let Some(text) = self.queued.pop() {
                    self.composer.insert(&text);
                }
                return Vec::new();
            }
            KeyCode::Esc if self.editing.is_some() => {
                self.editing = None;
                self.composer.clear();
                return Vec::new();
            }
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
            Msg::Event(event) => self.on_event(event),
            Msg::Key(key) => self.on_key(key),
            Msg::Paste { text } => {
                if self.overlay.is_none() && self.approval.is_none() {
                    self.composer.insert(&text);
                }
                Vec::new()
            }
            Msg::Resize { cols, rows } => {
                let rows = rows.max(1);
                // A taller terminal adds its rows below the region, which takes them to stay on the last row. A
                // shorter one may have scrolled the region up or cut it from below: the region keeps what fits,
                // and holding a row too many only scrolls the transcript, where a row too few would leave a gap.
                self.held = self
                    .held
                    .saturating_add(rows.saturating_sub(self.rows))
                    .min(rows);
                self.cols = cols.max(1);
                self.rows = rows;
                Vec::new()
            }
            Msg::Tick { at } => {
                self.now = self.now.max(at);
                if self
                    .settle
                    .as_ref()
                    .is_some_and(|settle| settle.is_done(self.now))
                {
                    self.commit_settle();
                }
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
///
/// The lines take their rows from the live region's ([`State::release`] has the rule), which never holds fewer than
/// the screen of this instant needs.
pub fn commit(state: &mut State) -> Vec<Line> {
    let lines = std::mem::take(&mut state.pending);
    let taken = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    state.held = state
        .held
        .saturating_sub(taken)
        .max(needed(state))
        .min(state.rows);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;
    use crate::event::{
        Ask, MoveKind, NodeId, Price, SessionCard, SessionId, TreeNode, TreeSnapshot,
    };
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

    /// The composer's first row: the last row that starts with the prompt mark.
    fn composer_row(rows: &[String]) -> usize {
        rows.iter()
            .rposition(|row| row.starts_with('›'))
            .unwrap_or(rows.len())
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
            ["", "second par▍"],
            "the open block is the top of the live region, after the blank row that will separate it in the scrollback, with the streaming cursor at its end"
        );
        event(&mut s, delta("agraph"));
        assert!(
            committed(&mut s).is_empty(),
            "more text in the open block commits nothing"
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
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
        let row = composer_row(&rows);
        assert_eq!(
            rows.get(row).map(String::as_str),
            Some("› 한글a"),
            "the composer holds the text"
        );
        assert_eq!(
            frame.cursor,
            Some((2 + 4 + 1, u16::try_from(row).unwrap())),
            "two syllables and a letter put the cursor at column 7 of the composer's row"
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
        let first = composer_row(&rows);
        assert_eq!(
            &rows[first..first + 3],
            ["› line one", "  line two", "  line three"],
            "three rows of composer"
        );
        assert_eq!(
            frame.cursor,
            Some((2 + 10, u16::try_from(first + 2).unwrap())),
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
            [],
            "enter while a turn runs does not send yet, and does not ring"
        );
        let (rows, _) = screen(&s);
        let at = composer_row(&rows);
        assert_eq!(
            rows.get(at).map(String::as_str),
            Some("›"),
            "the composer is free for the next message"
        );
        assert_eq!(
            rows.get(at + 1).map(String::as_str),
            Some("  ↳ more · queued"),
            "the queued message is in view under the composer, its note shortened to fit: {rows:?}"
        );
        event(&mut s, delta("ok\n\n"));
        assert_eq!(
            reduce(&mut s, Msg::Event(UiEvent::TurnEnded { stop: Stop::Done })),
            [Effect::Submit {
                text: "more".to_owned()
            }],
            "the turn's end sends it, as Enter would have"
        );
        assert!(s.is_running(), "and its turn runs");
        assert!(s.queued.is_empty(), "the queue is drained");
        assert!(
            committed(&mut s).iter().any(|l| l == "› more"),
            "it is echoed like a typed message"
        );
    }

    #[test]
    fn an_earlier_turn_is_not_edited_while_a_turn_runs() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        type_text(&mut s, "go");
        enter(&mut s);
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert!(
            s.editing.is_none(),
            "a branch starts from a finished turn, so what is queued during a run is always a plain message"
        );
    }

    #[test]
    fn a_queued_message_can_be_taken_back_and_a_refusal_returns_it() {
        let mut s = state(60, 12);
        type_text(&mut s, "first");
        enter(&mut s);
        type_text(&mut s, "second");
        enter(&mut s);
        type_text(&mut s, "third");
        enter(&mut s);
        assert_eq!(s.queued, ["second", "third"]);
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert_eq!(s.queued, ["second"], "up takes the last one back");
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(composer_row(&rows)).map(String::as_str),
            Some("› third"),
            "to edit in the composer"
        );
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "engine stopped".to_owned(),
                next_step: "restart it".to_owned(),
            },
        );
        assert!(s.queued.is_empty(), "nothing is sent into a refusal");
        let (rows, _) = screen(&s);
        let at = composer_row(&rows);
        assert_eq!(
            rows.get(at..at + 2),
            Some(&["› second".to_owned(), "  third".to_owned()][..]),
            "the queue and the draft come back to the composer, in order: {rows:?}"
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
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(composer_row(&rows)).map(String::as_str),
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
                .any(|r| r.starts_with("∙ waiting: engine re-reading 14k tokens (6s) ───")),
            "wait line, inset in the status rule: {rows:?}"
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
                ask: Ask::Command {
                    command: "cargo test".to_owned(),
                    folder: None,
                },
                always: Some("this exact command".to_owned()),
            },
        );
        let (rows, frame) = screen(&s);
        assert!(
            rows.iter().any(|r| r == "│  $ cargo test"),
            "the card is in the region: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.starts_with("∙ waiting: approval (0s) ───")),
            "and the status line says a decision is awaited (the card above says what): {rows:?}"
        );
        assert_eq!(
            frame.cursor, None,
            "the composer has no cursor while a decision is pending"
        );
        assert!(
            reduce(&mut s, Msg::Key(Key::char('x'))).is_empty(),
            "other keys do nothing"
        );
        assert!(
            reduce(&mut s, Msg::Key(Key::char('a'))).is_empty()
                && reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))).is_empty(),
            "a person typing when the card appears does not answer it"
        );
        at(&mut s, crate::approval::ARM_MS - 80);
        assert!(reduce(&mut s, Msg::Key(Key::char('y'))).is_empty());
        at(&mut s, crate::approval::ARM_MS);
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Right)));
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::Decide {
                id: 7,
                decision: Decision::AllowAlways
            }],
            "right moves to always and enter takes the selected choice"
        );
        assert!(s.approval.is_none(), "and the card goes away");
        for (step, (key, decision)) in [
            ('y', Decision::AllowOnce),
            ('a', Decision::AllowAlways),
            ('n', Decision::Reject),
        ]
        .into_iter()
        .enumerate()
        {
            let since = 1_000 * (u64::try_from(step).unwrap_or(0) + 1);
            at(&mut s, since);
            event(
                &mut s,
                UiEvent::ApprovalRequested {
                    id: 8,
                    tool: "shell".to_owned(),
                    ask: Ask::Other {
                        summary: "x".to_owned(),
                    },
                    always: Some("x".to_owned()),
                },
            );
            at(&mut s, since + crate::approval::ARM_MS);
            assert_eq!(
                reduce(&mut s, Msg::Key(Key::char(key))),
                [Effect::Decide { id: 8, decision }],
                "{key} decides directly"
            );
        }
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 9,
                tool: "shell".to_owned(),
                ask: Ask::Other {
                    summary: "x".to_owned(),
                },
                always: None,
            },
        );
        at(&mut s, 5_000);
        assert!(
            reduce(&mut s, Msg::Key(Key::char('a'))).is_empty(),
            "a does nothing when the call offers no always"
        );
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
            ["Running the tests.", ""],
            "text before a tool is final when the tool starts, with a blank row before the card"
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
                outcome: ToolOutcome::Done { exit: Some(101) },
                took_ms: None,
            },
        );
        assert_eq!(
            committed(&mut s),
            ["✗ shell cargo test  exit 101  3s"],
            "a failed tool keeps its exit code"
        );
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 9,
                outcome: ToolOutcome::Done { exit: None },
                took_ms: None,
            },
        );
        assert_eq!(
            committed(&mut s),
            ["? tool #9  not seen starting"],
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
        at(&mut s, 2_000);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.ends_with(" thinking (2s) · third thou")),
            "while it runs: how long, and the line being written: {rows:?}"
        );
        event(&mut s, delta("Answer."));
        assert_eq!(
            committed(&mut s),
            ["· thought for 2s: third thou (+2 more)", ""],
            "when the answer starts it collapses to its last line, a blank row above the prose"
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
                reused: Some(Tokens(8_800)),
                reread: Some(Tokens(1_200)),
                verdict: Some(UiVerdict::Displaced {
                    why: "branch switch".to_owned(),
                }),
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(!s.is_running(), "the turn is over");
        assert_eq!(
            committed(&mut s),
            ["Done."],
            "the answer is final; the meter is still filling in the region"
        );
        assert_eq!(
            s.tick_interval(),
            Some(80),
            "an idle UI with a filling meter still wants the clock"
        );
        at(&mut s, crate::meter::SETTLE_TICKS * TICK_MS);
        assert_eq!(
            committed(&mut s),
            [
                "",
                "███████████░  88% warm",
                "8.8k reused · 1.2k re-read — branch switch",
                ""
            ],
            "on the tick after its last frame: a blank, the meter, a blank"
        );
        assert_eq!(s.tick_interval(), None, "and then the clock can stop");
    }

    #[test]
    fn the_tree_overlay_switches_by_effect() {
        let mut s = state(50, 10);
        let node = |id, parent: Option<u64>, label: &str| TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn: 1,
            tokens: Some(Tokens(1_000)),
            price: Price::default(),
            prompt: None,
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
                kept_tokens: Some(Tokens(4_000)),
            },
        );
        assert_eq!(
            committed(&mut s).get(1).map(String::as_str),
            Some("  ╰─ branch from turn 1 · 4.0k kept warm"),
            "the fork rule goes to the scrollback"
        );
        assert!(
            screen(&s).0.iter().any(|r| r.ends_with(" start › plan ─")),
            "the breadcrumb is at the right of the status rule"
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
        assert!(s.overlay.is_none(), "and closes the overlay");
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
            rows.iter().any(|r| r.starts_with("  1m05s ───")),
            "turn: the clock alone, no second ember or word while the tool row has one: {rows:?}"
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
                ask: Ask::Command {
                    command: "rm -rf target".to_owned(),
                    folder: Some("~/src".to_owned()),
                },
                always: None,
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

    fn ended(s: &mut State, stop: Stop) {
        event(s, UiEvent::TurnEnded { stop });
    }

    fn usage(s: &mut State) {
        event(
            s,
            UiEvent::Usage {
                reused: Some(Tokens(41_200)),
                reread: Some(Tokens(312)),
                verdict: Some(UiVerdict::Met),
            },
        );
    }

    #[test]
    fn a_settling_meter_is_committed_before_whatever_comes_next() {
        let mut s = state(100, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        event(&mut s, delta("Done."));
        usage(&mut s);
        ended(&mut s, Stop::Done);
        committed(&mut s);
        at(&mut s, 160);
        assert!(
            screen(&s).0.iter().any(|r| r.contains("warm · 41k reused")),
            "the meter fills in the region first"
        );
        type_text(&mut s, "next");
        enter(&mut s);
        let lines = committed(&mut s);
        assert_eq!(
            lines.get(1).map(String::as_str),
            Some("███████████████████░  99% warm · 41k reused · 312 re-read"),
            "a prompt sent mid-fill commits the meter first, settled: {lines:?}"
        );
        assert_eq!(
            lines.get(3).map(String::as_str),
            Some("› next"),
            "then the prompt: {lines:?}"
        );
        assert!(s.settle.is_none(), "nothing is left settling");
    }

    fn reduced(cols: u16, rows: u16) -> State {
        State::new(Config {
            cols,
            rows,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Reduced,
        })
    }

    fn request(
        s: &mut State,
        reused: Option<u64>,
        reread: Option<u64>,
        verdict: Option<UiVerdict>,
    ) {
        event(
            s,
            UiEvent::Usage {
                reused: reused.map(Tokens),
                reread: reread.map(Tokens),
                verdict,
            },
        );
    }

    #[test]
    fn the_wait_gives_way_at_the_first_token() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::FirstToken,
                since: Mono(0),
            },
        );
        assert!(
            s.working_lit(),
            "before any output the run's indicator is lit"
        );
        event(&mut s, delta("Hel"));
        assert!(
            s.wait.is_none(),
            "the first token ends the wait, with no event of its own"
        );
        assert!(!s.working_lit(), "and the output takes the ember");
        let (rows, _) = screen(&s);
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("waiting") || r.contains("working")),
            "the word gives way to the output: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("  0s ")),
            "a quiet clock stays in its column: {rows:?}"
        );
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Retry { attempt: 2 },
                since: Mono(0),
            },
        );
        event(&mut s, UiEvent::WaitEnded);
        assert!(s.wait.is_none(), "a wait the core ends goes");
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Engine {
                    reread: Tokens(9_000),
                },
                since: Mono(0),
            },
        );
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "read".to_owned(),
                command: None,
            },
        );
        assert!(s.wait.is_none(), "a tool call is output too");
        assert!(!s.working_lit(), "the running tool carries the ember");
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 1,
                outcome: ToolOutcome::Done { exit: None },
                took_ms: Some(5),
            },
        );
        assert!(
            s.working_lit(),
            "between requests nothing else is alive, so the run's indicator is lit again"
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.contains("working") && !r.starts_with(' ')),
            "{rows:?}"
        );
    }

    #[test]
    fn a_stop_returns_the_queue_and_a_cut_sends_it() {
        let mut s = state(60, 12);
        type_text(&mut s, "first");
        enter(&mut s);
        type_text(&mut s, "second");
        enter(&mut s);
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        assert_eq!(
            event(
                &mut s,
                UiEvent::TurnEnded {
                    stop: Stop::Cancelled
                }
            ),
            [],
            "the person stopped the run: nothing starts behind their back"
        );
        assert!(!s.is_running());
        assert!(s.queued.is_empty());
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(composer_row(&rows)).map(String::as_str),
            Some("› second"),
            "the queued message is back in the composer"
        );
        enter(&mut s);
        type_text(&mut s, "third");
        enter(&mut s);
        assert_eq!(
            event(
                &mut s,
                UiEvent::TurnEnded {
                    stop: Stop::Cut {
                        why: "length limit".to_owned()
                    }
                }
            ),
            [Effect::Submit {
                text: "third".to_owned()
            }],
            "a run the model ended sends the next one"
        );
    }

    #[test]
    fn an_unknown_priced_node_is_still_reachable() {
        let mut s = state(80, 20);
        let mut tree = tree_with_prompts();
        for node in &mut tree.nodes {
            node.price.reread = None;
        }
        let target = tree
            .nodes
            .iter()
            .find(|n| n.id != tree.active)
            .map(|n| n.id);
        event(&mut s, UiEvent::TreeChanged { tree });
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        let mut effects = Vec::new();
        for _ in 0..4 {
            effects = reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
            if s.tree.selected_node().map(|n| n.id) == target {
                break;
            }
        }
        assert!(effects.is_empty());
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.ends_with("re-read ?")),
            "shown as unknown, not left out: {rows:?}"
        );
        assert!(
            rows.last().is_some_and(|r| r.ends_with("price unknown")),
            "{rows:?}"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::SwitchTo {
                node: target.unwrap_or(NodeId(0))
            }],
            "and Enter still moves there"
        );
    }

    fn move_read(s: &mut State, what: MoveKind, reread: u64, quoted: Option<u64>) {
        event(
            s,
            UiEvent::MoveRead {
                what,
                reread: Tokens(reread),
                quoted: quoted.map(Tokens),
            },
        );
    }

    #[test]
    fn a_move_s_first_request_is_drawn_under_the_meter_of_the_last() {
        let mut s = reduced(100, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(3_163), Some(21), Some(UiVerdict::Met));
        move_read(&mut s, MoveKind::Switch, 21, Some(874));
        request(&mut s, Some(3_900), Some(128), None);
        event(&mut s, delta("Done.\n\n"));
        let mid = committed(&mut s);
        assert!(
            !mid.iter().any(|l| l.contains('↪')),
            "held for the turn's end: {mid:?}"
        );
        ended(&mut s, Stop::Done);
        let end = committed(&mut s);
        let meter = end
            .iter()
            .position(|l| l.ends_with("last of 2 requests"))
            .unwrap_or(end.len());
        assert_eq!(
            end.get(meter + 1).map(String::as_str),
            Some("↪ the switch re-read 21 · quoted up to 874"),
            "the row under the meter: the first request's count, the meter's are the last's: {end:?}"
        );
        assert_eq!(
            end.get(meter + 2).map(String::as_str),
            Some(""),
            "spaced as the meter: {end:?}"
        );
        type_text(&mut s, "again");
        enter(&mut s);
        request(&mut s, Some(40_000), Some(100), None);
        event(&mut s, delta("Done."));
        ended(&mut s, Stop::Done);
        let next = committed(&mut s);
        assert!(
            !next.iter().any(|l| l.contains('↪')),
            "the next run owes nothing: {next:?}"
        );
    }

    #[test]
    fn a_move_s_row_stands_without_a_meter_above_a_refusal_and_outside_a_turn() {
        let mut s = reduced(100, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(3_163), Some(21), None);
        move_read(&mut s, MoveKind::Branch, 21, None);
        request(&mut s, None, None, None);
        event(&mut s, delta("Done."));
        ended(&mut s, Stop::Done);
        let alone = committed(&mut s);
        assert!(
            !alone.iter().any(|l| l.contains("warm ·")),
            "the last request came without counts: no meter: {alone:?}"
        );
        let row = alone
            .iter()
            .position(|l| l == "↪ the branch re-read 21")
            .ok_or_else(|| format!("{alone:?}"));
        assert!(
            row.is_ok_and(|row| {
                alone.get(row.wrapping_sub(1)).is_some_and(String::is_empty)
                    && alone.get(row + 1).is_some_and(String::is_empty)
            }),
            "the row alone, spaced as a meter: {alone:?}"
        );

        type_text(&mut s, "again");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(3_163), Some(21), None);
        move_read(&mut s, MoveKind::Retry, 21, None);
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "unreadable_call: x".to_owned(),
                next_step: "y".to_owned(),
            },
        );
        let refused = committed(&mut s);
        let row = refused.iter().position(|l| l == "↪ the retry re-read 21");
        let refusal = refused.iter().position(|l| l.contains("unreadable_call"));
        assert!(
            row.zip(refusal).is_some_and(|(row, refusal)| row < refusal),
            "a refusal ends the turn: the row stands above it: {refused:?}"
        );

        move_read(&mut s, MoveKind::Resume, 9, Some(0));
        let idle = committed(&mut s);
        assert_eq!(
            idle,
            ["↪ the resume re-read 9 · quoted warm", ""],
            "outside a turn, at once"
        );
    }

    #[test]
    fn one_meter_per_run_with_the_last_request_and_their_count() {
        let mut s = reduced(100, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(1_000), Some(9_000), Some(UiVerdict::Missed));
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "read".to_owned(),
                command: None,
            },
        );
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 1,
                outcome: ToolOutcome::Done { exit: None },
                took_ms: Some(12),
            },
        );
        request(&mut s, Some(9_000), Some(400), Some(UiVerdict::Met));
        request(&mut s, Some(30_000), Some(14_000), None);
        event(&mut s, delta("Done.\n\n"));
        let mid = committed(&mut s);
        assert!(
            !mid.iter().any(|l| l.contains("warm ·")),
            "no meter between the requests: {mid:?}"
        );
        assert!(mid.iter().any(|l| l == "✓ read  12 ms"), "{mid:?}");
        ended(&mut s, Stop::Done);
        let end = committed(&mut s);
        let meters: Vec<&String> = end.iter().filter(|l| l.contains("warm ·")).collect();
        assert_eq!(
            meters,
            ["██████████████░░░░░░  68% warm · 30k reused · 14k re-read · last of 3 requests"],
            "one meter, after the answer: the last request's counts, no verdict word: {end:?}"
        );
        type_text(&mut s, "again");
        enter(&mut s);
        request(&mut s, Some(40_000), Some(100), None);
        event(&mut s, delta("Done."));
        ended(&mut s, Stop::Done);
        let next = committed(&mut s);
        assert!(
            next.iter().any(|l| l.ends_with("100 re-read")),
            "the next run counts from zero: one request, no count: {next:?}"
        );
    }

    #[test]
    fn usage_without_counts_draws_no_meter() {
        let mut s = reduced(80, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Done."));
        request(&mut s, None, None, None);
        ended(&mut s, Stop::Done);
        assert_eq!(
            committed(&mut s),
            ["Done.", ""],
            "the answer and its blank, nothing more"
        );
        assert!(s.last_usage.is_none(), "and no gauge");
    }

    #[test]
    fn a_cut_answer_is_marked_calmly() {
        let mut s = state(80, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Half of it"));
        at(&mut s, 3_100);
        ended(
            &mut s,
            Stop::Cut {
                why: "length limit".to_owned(),
            },
        );
        assert_eq!(
            committed(&mut s),
            [
                "Half of it",
                "",
                "◌ cut short after 3s · length limit · the answer above is partial",
                ""
            ],
            "a blank row, then what cut it and what the text above is; no refusal"
        );
    }

    #[test]
    fn a_user_message_restores_a_prompt_without_starting_a_turn() {
        let mut s = state(40, 12);
        assert_eq!(
            event(
                &mut s,
                UiEvent::UserMessage {
                    text: "fix the parser".to_owned(),
                },
            ),
            [],
            "nothing is sent"
        );
        assert!(!s.is_running(), "no turn runs");
        assert_eq!(
            committed(&mut s),
            ["› fix the parser", ""],
            "the prompt as it was typed"
        );
        event(&mut s, delta("an answer whose end never came"));
        event(
            &mut s,
            UiEvent::UserMessage {
                text: "next".to_owned(),
            },
        );
        assert_eq!(
            committed(&mut s),
            ["an answer whose end never came", "› next", ""],
            "a restored message goes below what streamed before it"
        );
    }

    #[test]
    fn the_model_and_the_context_fill_the_status_line() {
        let mut s = reduced(100, 12);
        event(
            &mut s,
            UiEvent::Opened {
                model: "qwen3.8-27b".to_owned(),
                engine: "bloomery".to_owned(),
                folder: "~/src/parser".to_owned(),
            },
        );
        let hint = |s: &State| screen(s).0.last().cloned().unwrap_or_default();
        assert!(hint(&s).ends_with("qwen3.8-27b"), "{:?}", hint(&s));
        event(
            &mut s,
            UiEvent::Context {
                used: Tokens(44_000),
                window: Some(Tokens(131_072)),
            },
        );
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx"),
            "{:?}",
            hint(&s)
        );
        type_text(&mut s, "q");
        enter(&mut s);
        request(&mut s, Some(30_000), Some(14_000), Some(UiVerdict::Met));
        ended(&mut s, Stop::Done);
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx · 68% warm"),
            "{:?}",
            hint(&s)
        );
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "fix parser".to_owned(),
            },
        );
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx · 68% warm · fix parser"),
            "the session's title last: {:?}",
            hint(&s)
        );
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "cargo test가 실패해. 원인을 찾아 고쳐 줘".to_owned(),
            },
        );
        s.cols = 200;
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx · 68% warm"),
            "a title over the status line's budget is left out, never cut mid-word, however wide the row: {:?}",
            hint(&s)
        );
        s.cols = 100;
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "fix parser".to_owned(),
            },
        );
        s.cols = 80;
        let row = hint(&s);
        assert!(
            row.ends_with("qwen3.8-27b · 44k/131k ctx · 68% warm") && !row.contains("^O"),
            "the status keeps its room before the last keys do: {row:?}"
        );
        s.cols = 50;
        assert!(
            hint(&s).ends_with("  44k/131k ctx · 68% warm"),
            "narrower, the model goes first: {:?}",
            hint(&s)
        );
    }

    #[test]
    fn an_overlay_or_a_waiting_call_holds_the_keys() {
        let mut s = state(60, 20);
        assert!(!s.holds_keys(), "the composer has them");
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 1,
                tool: "shell".to_owned(),
                ask: Ask::Other {
                    summary: "x".to_owned(),
                },
                always: None,
            },
        );
        assert!(s.holds_keys(), "a waiting call takes them");
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "r".to_owned(),
                next_step: "n".to_owned(),
            },
        );
        assert!(!s.holds_keys(), "and gives them back when it goes");
        event(
            &mut s,
            UiEvent::SessionsListed {
                sessions: Vec::new(),
            },
        );
        assert!(s.holds_keys(), "an overlay takes them");
    }

    #[test]
    fn the_tree_selection_is_read_while_the_tree_is_open_and_an_unknown_count_says_nothing_made_up()
    {
        let mut s = state(60, 20);
        let mut tree = tree_with_prompts();
        for node in &mut tree.nodes {
            node.tokens = None;
        }
        event(&mut s, UiEvent::TreeChanged { tree });
        assert_eq!(s.tree_selection(), None, "no tree open, no selection");
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        assert_eq!(
            s.tree_selection(),
            Some(NodeId(3)),
            "the tree opens on the active node"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert_eq!(
            s.tree_selection(),
            Some(NodeId(2)),
            "and follows the selection"
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.contains("fix parser") && r.contains(" ?  re-read")),
            "an unknown count is a question mark: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert_eq!(s.tree_selection(), None, "an edit closes the tree");
        let effects = reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter)));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Edit {
                    node: NodeId(2),
                    ..
                }]
            ),
            "{effects:?}"
        );
        let lines = committed(&mut s);
        assert!(
            lines.iter().any(|l| l.ends_with("branch from turn 1")),
            "the rule names the turn: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("shares")),
            "and says nothing of a count it does not have: {lines:?}"
        );
    }

    #[test]
    fn one_blank_between_groups_and_none_inside_one() {
        let mut s = reduced(80, 24);
        type_text(&mut s, "fix the parser");
        enter(&mut s);
        let mut all = committed(&mut s);
        event(&mut s, delta("Let me look."));
        for (id, name) in [(1, "read"), (2, "shell")] {
            if id == 2 {
                event(
                    &mut s,
                    UiEvent::ReasoningDelta {
                        text: "now run it".to_owned(),
                    },
                );
            }
            event(
                &mut s,
                UiEvent::ToolStarted {
                    id,
                    name: name.to_owned(),
                    command: None,
                },
            );
            event(
                &mut s,
                UiEvent::ToolFinished {
                    id,
                    outcome: ToolOutcome::Done { exit: None },
                    took_ms: Some(12),
                },
            );
        }
        request(&mut s, Some(9_000), Some(400), None);
        event(
            &mut s,
            delta("The parser drops the last token.\n\nFixed it."),
        );
        request(&mut s, Some(30_000), Some(14_000), None);
        ended(&mut s, Stop::Done);
        all.extend(committed(&mut s));
        assert_eq!(
            all,
            [
                "› fix the parser",
                "",
                "Let me look.",
                "",
                "✓ read  12 ms",
                "· thought: now run it",
                "✓ shell  12 ms",
                "",
                "The parser drops the last token.",
                "",
                "Fixed it.",
                "",
                "██████████████░░░░░░  68% warm · 30k reused · 14k re-read · last of 2 requests",
                "",
            ],
            "prompt, work, answer, meter: one blank between, none inside"
        );
    }

    #[test]
    fn with_reduced_motion_nothing_waits_to_be_final() {
        let mut s = State::new(Config {
            cols: 80,
            rows: 20,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Reduced,
        });
        event(
            &mut s,
            UiEvent::Opened {
                model: "m".to_owned(),
                engine: "e".to_owned(),
                folder: "f".to_owned(),
            },
        );
        assert_eq!(
            committed(&mut s),
            [
                "",
                " ─────╲ ╱──     ▀█▀ █▀█ █▄ █ █▀▀ █▀",
                "       ╳ ████    █  █▄█ █ ▀█ █▄█ ▄█",
                " ─────╱ ╲──     m · e · f",
                ""
            ],
            "the opening is final at once, settled"
        );
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        usage(&mut s);
        ended(&mut s, Stop::Done);
        assert_eq!(
            committed(&mut s).len(),
            3,
            "the meter is final at once, between its blanks"
        );
        assert_eq!(s.tick_interval(), None, "and nothing asks for the clock");
    }

    #[test]
    fn escape_stops_the_turn_and_marks_the_partial_answer() {
        let mut s = state(80, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Half of an ans"));
        at(&mut s, 2_400);
        assert!(
            screen(&s).0.iter().any(|r| r == "Half of an ans▍"),
            "the answer streams with a cursor at its end"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
            [Effect::Interrupt],
            "escape asks the harness to stop"
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.starts_with("◌ stopping…")),
            "the status line says the stop is on its way: {rows:?}"
        );
        assert!(
            !rows.iter().any(|r| r.contains('▍')),
            "and the cursor stops at once: {rows:?}"
        );
        ended(&mut s, Stop::Cancelled);
        assert_eq!(
            committed(&mut s),
            [
                "Half of an ans",
                "",
                "◌ stopped after 2s · the answer above is partial",
                ""
            ],
            "the partial answer stays, then a blank row and its mark, with a clean end"
        );
        assert!(
            s.stopping.is_none() && !s.is_running(),
            "and the turn is over"
        );
    }

    fn tree_with_prompts() -> TreeSnapshot {
        let node = |id, parent: Option<u64>, label: &str, turn, tokens| TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn,
            tokens: Some(Tokens(tokens)),
            price: Price {
                reread: Some(Tokens(if id == 1 { 0 } else { 2_000 })),
                seconds: None,
            },
            prompt: Some(format!("{label} please")),
        };
        TreeSnapshot {
            nodes: vec![
                node(1, None, "start", 1, 1_200),
                node(2, Some(1), "fix parser", 2, 4_800),
                node(3, Some(2), "add test", 3, 8_800),
            ],
            active: NodeId(3),
        }
    }

    #[test]
    fn an_edit_s_breadcrumb_follows_its_branch_when_sent_and_glows_once() {
        let mut s = state(80, 20);
        let tree = tree_with_prompts();
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        let crumb = |s: &State| {
            let (rows, _) = screen(s);
            rows.into_iter()
                .find(|r| r.ends_with(" ─") && r.contains(" › "))
                .unwrap_or_default()
        };
        assert!(crumb(&s).ends_with("start › fix parser › add test ─"));
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::char('e')));
        type_text(&mut s, " with nom\nand a test");
        enter(&mut s);
        assert!(
            crumb(&s).ends_with("start › fix parser please with nom ─"),
            "on the new branch from the send, the message's first line: {}",
            crumb(&s)
        );
        assert_eq!(s.crumb_heat(), Some(6), "the move glows when it is drawn");
        at(&mut s, 3_000);
        assert_eq!(s.crumb_heat(), None, "and cools");
        let mut after = tree;
        after.nodes.push(TreeNode {
            id: NodeId(4),
            parent: Some(NodeId(1)),
            label: "fix parser please with nom".to_owned(),
            turn: 2,
            tokens: Some(Tokens(5_000)),
            price: Price::default(),
            prompt: None,
        });
        after.active = NodeId(4);
        event(&mut s, UiEvent::TreeChanged { tree: after });
        assert_eq!(
            s.crumb_heat(),
            None,
            "the tree read after the run is no second move"
        );
        assert!(crumb(&s).ends_with("start › fix parser please with nom ─"));
    }

    #[test]
    fn the_edit_rule_uses_the_row_before_the_breadcrumb_takes_what_is_left() {
        let mut s = state(100, 20);
        let mut tree = tree_with_prompts();
        for node in &mut tree.nodes {
            node.label = format!("{} and then a good deal more and more", node.label);
            node.price.reread = None;
        }
        event(&mut s, UiEvent::TreeChanged { tree });
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::char('e')));
        let (rows, _) = screen(&s);
        let rule = rows
            .iter()
            .find(|r| r.starts_with("editing "))
            .cloned()
            .unwrap_or_default();
        assert!(
            rule.starts_with("editing turn 2 · branch from turn 1 · price unknown ─"),
            "the state whole: {rule}"
        );
        assert!(
            rule.ends_with(" add test and then a good deal more and more ─"),
            "and the breadcrumb in what is left (44 cells: its last label whole, the path before it gone): {rule}"
        );
    }

    #[test]
    fn editing_an_earlier_turn_sends_a_branch_with_its_rule() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert!(
            reduce(&mut s, Msg::Key(Key::char('e'))).is_empty(),
            "e edits the selected turn's message"
        );
        assert!(s.overlay.is_none(), "back inline to edit");
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r == "› fix parser please"),
            "the composer holds the old message: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.starts_with("editing turn 2 · branch from turn 1 · warm ─")),
            "the status rule says what sending will do: {rows:?}"
        );
        type_text(&mut s, " with nom");
        assert_eq!(
            enter(&mut s),
            [Effect::Edit {
                node: NodeId(2),
                text: "fix parser please with nom".to_owned()
            }],
            "enter sends the edit as a branch of that turn"
        );
        let lines = committed(&mut s);
        assert_eq!(
            lines.get(1..3),
            Some(
                &[
                    "  ╰─ branch from turn 1 · shares 1.2k tokens".to_owned(),
                    "› fix parser please with nom".to_owned()
                ][..]
            ),
            "the rule, then the edited message: {lines:?}"
        );
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Some(Tokens(1_200)),
            },
        );
        assert!(
            committed(&mut s).is_empty(),
            "the core's fork event for the edit draws no second rule"
        );
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Some(Tokens(1_200)),
            },
        );
        assert_eq!(
            committed(&mut s).len(),
            2,
            "a fork the person did not start here is drawn"
        );
    }

    #[test]
    fn a_fork_the_core_never_confirmed_does_not_swallow_the_next() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::char('e')));
        enter(&mut s);
        committed(&mut s);
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        committed(&mut s);
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Some(Tokens(1_200)),
            },
        );
        assert_eq!(
            committed(&mut s).len(),
            2,
            "after the turn ends, a fork from the same turn is a new one and is drawn"
        );
    }

    fn long_diff_approval(s: &mut State) {
        let diff = (0..40)
            .map(|i| format!("+    let t{i} = {i};\n"))
            .collect::<Vec<_>>()
            .concat();
        event(
            s,
            UiEvent::ApprovalRequested {
                id: 9,
                tool: "edit".to_owned(),
                ask: Ask::Diff {
                    path: "src/lexer.rs".to_owned(),
                    diff,
                },
                always: None,
            },
        );
    }

    #[test]
    fn v_shows_the_whole_call_and_its_keys_still_decide() {
        let mut s = state(60, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        long_diff_approval(&mut s);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.starts_with("│  … ") && r.ends_with("more lines · v shows all")),
            "a cut card says how much is hidden and how to see it: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::char('v')));
        let (rows, frame) = screen(&s);
        assert!(frame.overlay, "the whole call is on the alternate screen");
        assert!(
            rows.first()
                .is_some_and(|r| r.starts_with("edit wants to change src/lexer.rs  +40")
                    && r.ends_with("↑↓ scroll  esc back")),
            "what the call wants, and the way back before the wordmark: {rows:?}"
        );
        assert_eq!(rows.get(2).map(String::as_str), Some("  +    let t0 = 0;"));
        assert!(
            rows.last().is_some_and(
                |r| r.starts_with("y allow once   n reject") && r.ends_with("1–9 of 40")
            ),
            "the choices and how far down the view is: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::End)));
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(10).map(String::as_str),
            Some("  +    let t39 = 39;")
        );
        assert!(rows.last().is_some_and(|r| r.ends_with("32–40 of 40")));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::PageDown)));
        assert_eq!(
            s.overlay
                .as_ref()
                .map(|o| matches!(o, Overlay::Whole { top: 31 })),
            Some(true),
            "the view stops at its last row"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        assert!(
            s.overlay.is_none() && s.approval.is_some(),
            "esc goes back to the card, deciding nothing"
        );
        reduce(&mut s, Msg::Key(Key::char('v')));
        at(&mut s, crate::approval::ARM_MS);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::char('y'))),
            [Effect::Decide {
                id: 9,
                decision: Decision::AllowOnce
            }],
            "y allows from the whole view"
        );
        assert!(s.overlay.is_none() && s.approval.is_none());
        long_diff_approval(&mut s);
        reduce(&mut s, Msg::Key(Key::char('v')));
        event(
            &mut s,
            UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            },
        );
        assert!(
            s.overlay.is_none(),
            "a call that stops waiting takes its whole view with it"
        );
    }

    #[test]
    fn a_waiting_card_keeps_the_clock_running_until_it_arms() {
        for (motion, focused, whole) in [
            (Motion::Full, true, false),
            (Motion::Reduced, true, false),
            (Motion::Full, false, false),
            (Motion::Full, true, true),
            (Motion::Reduced, false, true),
        ] {
            let mut s = state(60, 12);
            s.motion = motion;
            s.focused = focused;
            type_text(&mut s, "go");
            enter(&mut s);
            long_diff_approval(&mut s);
            if whole {
                reduce(&mut s, Msg::Key(Key::char('v')));
            }
            // Drive the clock only as the UI asks, as a runtime does.
            let mut now = s.now.0;
            while let Some(interval) = s.tick_interval() {
                if s.approval.as_ref().is_some_and(|a| a.armed(s.now)) {
                    break;
                }
                assert_eq!(
                    interval, TICK_MS,
                    "{motion:?} {focused} {whole}: the tick, not a second"
                );
                now += interval;
                at(&mut s, now);
            }
            assert_eq!(
                reduce(&mut s, Msg::Key(Key::char('y'))),
                [Effect::Decide {
                    id: 9,
                    decision: Decision::AllowOnce
                }],
                "{motion:?} focused {focused} whole {whole}: the card arms on the asked-for ticks"
            );
        }
    }

    #[test]
    fn a_resumed_session_starts_from_a_fresh_tree_and_gauge() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        event(&mut s, UiEvent::TurnStarted);
        usage(&mut s);
        ended(&mut s, Stop::Done);
        assert!(s.last_usage.is_some());
        event(
            &mut s,
            UiEvent::Resumed {
                turns: 4,
                warm: Some(Tokens(0)),
                will_reread: Some(Tokens(9_000)),
                seconds: Some(4),
            },
        );
        assert!(s.last_usage.is_none(), "the old session's gauge goes");
        let mut other = tree_with_prompts();
        other.active = NodeId(2);
        event(&mut s, UiEvent::TreeChanged { tree: other });
        let lines = committed(&mut s);
        assert!(
            !lines.iter().any(|l| l.contains("switched")),
            "the new session's tree is no move within the old one: {lines:?}"
        );
        assert!(s.moved_at.is_none(), "and the breadcrumb does not glow");
    }

    #[test]
    fn escape_cancels_an_edit() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert!(s.editing.is_some(), "editing the active turn");
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        assert!(
            s.editing.is_none() && s.composer.is_empty(),
            "escape leaves the edit and its text"
        );
    }

    #[test]
    fn the_session_list_resumes_by_effect() {
        let mut s = state(80, 20);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('o'))),
            [Effect::ListSessions],
            "control-o asks the core for the list"
        );
        let card = |id: u64| SessionCard {
            id: SessionId(id),
            title: format!("session {id}"),
            folder: "~/src".to_owned(),
            model: "m".to_owned(),
            age_secs: 60,
            turns: 2,
            tokens: Some(Tokens(900)),
            price: Price::default(),
        };
        event(
            &mut s,
            UiEvent::SessionsListed {
                sessions: vec![card(1), card(2)],
            },
        );
        let (rows, frame) = screen(&s);
        assert!(
            frame.overlay && rows.iter().any(|r| r.starts_with("▸ session 1")),
            "the list opens on the newest: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Down)));
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::Resume {
                session: SessionId(2)
            }],
            "enter resumes the selected session"
        );
        assert!(s.overlay.is_none(), "and closes the list");
        type_text(&mut s, "q");
        enter(&mut s);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('o'))),
            [Effect::Bell],
            "not while a turn runs"
        );
    }

    #[test]
    fn the_breadcrumb_glows_after_a_move_and_cools() {
        let mut s = state(80, 20);
        let mut tree = tree_with_prompts();
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        assert_eq!(s.crumb_heat(), None, "the first tree is no move");
        let mut stepped = tree.clone();
        stepped.nodes.push(TreeNode {
            id: NodeId(4),
            parent: Some(NodeId(3)),
            label: "next".to_owned(),
            turn: 4,
            tokens: Some(Tokens(9_000)),
            price: Price::default(),
            prompt: None,
        });
        stepped.active = NodeId(4);
        event(&mut s, UiEvent::TreeChanged { tree: stepped });
        assert_eq!(s.crumb_heat(), None, "a turn that steps forward is no move");
        assert!(committed(&mut s).is_empty(), "and leaves no mark");
        tree.active = NodeId(2);
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        assert_eq!(s.crumb_heat(), Some(6), "a move starts white-hot");
        assert_eq!(
            committed(&mut s),
            [
                "↪ switched to turn 2 · fix parser · next turn re-reads up to 2.0k",
                ""
            ],
            "and the transcript says where it went and what the next turn re-reads"
        );
        tree.nodes.push(TreeNode {
            id: NodeId(9),
            parent: Some(NodeId(1)),
            label: "branch".to_owned(),
            turn: 2,
            tokens: Some(Tokens(1_500)),
            price: Price::default(),
            prompt: None,
        });
        tree.active = NodeId(9);
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        assert!(
            committed(&mut s).is_empty(),
            "a move to a new node is a branch: its fork rule speaks, not a switch line"
        );
        tree.active = NodeId(2);
        event(&mut s, UiEvent::TreeChanged { tree });
        assert_eq!(
            s.tick_interval(),
            Some(80),
            "and wants the clock while it cools"
        );
        at(&mut s, CRUMB_GLOW_TICKS * TICK_MS);
        assert_eq!(s.crumb_heat(), None, "cooled back to the ember");
        assert_eq!(s.tick_interval(), None, "and the clock can stop");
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
                outcome: ToolOutcome::Done { exit: Some(0) },
                took_ms: None,
            }),
            6 => Msg::Event(UiEvent::ApprovalRequested {
                id: 1,
                tool: "t".to_owned(),
                ask: Ask::Other { summary: word(rng) },
                always: (rng.below(2) == 0).then(|| word(rng)),
            }),
            7 => Msg::Event(UiEvent::TurnEnded {
                stop: if rng.below(2) == 0 {
                    Stop::Done
                } else {
                    Stop::Cancelled
                },
            }),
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
