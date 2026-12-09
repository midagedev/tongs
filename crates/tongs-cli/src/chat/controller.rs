//! The chat without its I/O: the UI, the frame pacer, the event mapping, the run's token and the open question, and
//! the rules that join them. The runtime ([`super::runtime`]) feeds it what arrives (a key, a core event, a question
//! from the approver, the end of a run, a signal) and carries out what it asks (start a prompt, write bytes, draw a
//! frame); everything that decides is here, where a test drives it without a terminal.
//!
//! - **Keys** go by [`super::keys::route`]: the open question first, then the running turn's cancel, then the composer.
//! - **A question** is shown by the core's `ApprovalRequested` event and answered through the approver's one-shot
//!   reply; the two arrive on different channels, so a decision made before the reply is there waits for it.
//! - **A queued message** is the composer's text: Enter while a run is on marks it, and it is sent (the UI's own Enter)
//!   when the run ends by itself. A cancel or a failure clears the mark and leaves the text to edit.
//! - **Quitting** cancels the run first and ends the chat only when the run has ended, so the journal is whole.
//! - **Frames**: every message marks the screen dirty, and a frame is drawn at most once per [`FRAME_MS`]: a burst of
//!   deltas or keys costs one frame.
//! - **The tree** is read again after every run and every move (a refresh, off the loop's thread: prices are a walk
//!   of the whole journal); one refresh is out at a time, and one asked for meanwhile follows it. A move (switch,
//!   branch) starts only with no run, move or refresh out; what follows it (an edit's text in the composer, a
//!   retry's run) and a message sent meanwhile wait for the refresh that draws it.
//! - **The clock**: the UI's instants are the runtime's plus a shift that grows by each replayed transcript's span, so
//!   a transcript played into the live UI keeps its own durations and the clock never goes back.

use std::mem;

use tokio::sync::oneshot;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::HeadName;
use tongs_core::events::{Event, Refusal};
use tongs_core::ids::EntryId;
use tongs_core::run::{RunEnd, RunError, SessionError, Stop};
use tongs_core::tools::Decision;
use tongs_tui::{
    Config, Effect, Key, KeyCode, Mono, Msg, NodeId, Pacer, Ui, UiEvent, copy_to_clipboard,
};

use super::approver::Ask;
use super::keys::{self, Facts, Route, Turn};
use super::map::{Mapper, Now, refusal_of};
use super::restore::Replay;
use super::tree::{Moved, Refreshed, Shown, Target};
use crate::exit::Exit;

/// The shortest time between two frames: about 60 a second (design §11.4).
// PIN(2026-12-09): design value, design §11.4 ("capped near 60 a second"); the same cap as tongs-tui's demo runtime.
pub(crate) const FRAME_MS: u64 = 16;

/// The reason a rejected call's `tool` entry gives the model.
const REJECTED: &str = "the person at the terminal rejected it";

/// What the runtime must do.
#[derive(Debug)]
pub(crate) enum Action {
    /// Run this prompt; the token cancels it.
    Prompt {
        /// The prompt, as typed.
        text: String,
        /// The run's token.
        cancel: CancellationToken,
    },
    /// Send the active path's last request again (`Session::resume_run`); the token cancels it.
    Resume {
        /// The run's token.
        cancel: CancellationToken,
    },
    /// Make head `name` at `at`, active (`Session::branch`).
    Branch {
        /// Where.
        at: EntryId,
        /// Its name.
        name: HeadName,
    },
    /// Make `head` active (`Session::switch`).
    Switch {
        /// The head.
        head: HeadName,
    },
    /// Read the tree and its prices again, off the loop's thread.
    Refresh {
        /// The move to draw from the tree read.
        moved: Option<Moved>,
        /// Whether the resume card is wanted.
        card: bool,
    },
    /// Write these bytes outside a frame: the bell, a clipboard copy.
    Bytes(Vec<u8>),
}

/// What follows a move, once the tree after it is read.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Then {
    /// Nothing: the person stands at the new place.
    Stand,
    /// Edit-and-resend: the message's text goes into the composer.
    Edit(String),
    /// A retry: the request is sent again.
    Resume,
}

/// What the UI holds that it keeps to itself, followed from the keys it took.
#[derive(Clone, Copy, Debug, Default)]
struct Held {
    /// The tree overlay is open ([`keys::overlay_after`]).
    overlay: bool,
    /// The composer may hold text the person typed ([`keys::writes`]); cleared by a send or a clear.
    draft: bool,
}

/// What a key fed to the UI on the person's behalf stands for: the UI knows one key where the chat has two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Feeding {
    /// Itself.
    #[default]
    Plain,
    /// The prompt's `y`, standing for `a`: allow always.
    Always,
    /// The overlay's Enter, standing for `r`: retry the answer at the node.
    Retry,
}

/// A refresh asked for.
#[derive(Debug, Default)]
struct Request {
    /// The move it draws.
    moved: Option<Moved>,
    /// Whether it shows the resume card.
    card: bool,
    /// What follows it.
    then: Option<Then>,
}

impl Request {
    /// Whether a message sent now waits for this refresh: it draws a move, or something follows it.
    const fn holds(&self) -> bool {
        self.moved.is_some() || self.then.is_some()
    }

    /// This request and `later` as one: the later move and follow-up win, a card asked by either stays.
    fn merge(self, later: Self) -> Self {
        Self {
            moved: later.moved.or(self.moved),
            card: self.card || later.card,
            then: later.then.or(self.then),
        }
    }
}

/// The run that is on.
#[derive(Debug)]
struct Run {
    /// Its token.
    cancel: CancellationToken,
    /// Whether the token was fired.
    cancelled: bool,
    /// Whether the core said it started (`RunStarted`): a run that ends before that sent no event of its end.
    started: bool,
}

/// The question asked of the person, joined from its two halves.
#[derive(Debug, Default)]
struct Question {
    /// The UI's prompt for it is on screen.
    shown: bool,
    /// The approver's reply, once its ask has arrived.
    reply: Option<oneshot::Sender<Decision>>,
    /// A decision made before the reply arrived.
    early: Option<Decision>,
}

/// The chat's state and rules.
#[derive(Debug)]
pub(crate) struct Controller {
    ui: Ui,
    pacer: Pacer,
    mapper: Mapper,
    /// The run that is on.
    run: Option<Run>,
    /// Enter was pressed while the run was on: the composer's text goes when it ends.
    queued: bool,
    /// A prompt the UI sent while a run was on, started when it ends (the router queues Enter, so this is a guard).
    next: Option<String>,
    /// The open question.
    question: Question,
    /// What the key being fed to the UI stands for.
    feeding: Feeding,
    /// The chat ends with this exit once no run is on.
    quit: Option<Exit>,
    /// What the runtime must do.
    actions: Vec<Action>,
    /// The UI events of the event being mapped; kept to reuse its room.
    scratch: Vec<UiEvent>,
    /// Added to the runtime's instants (see the module's docs).
    shift: u64,
    /// The runtime's last instant.
    last: Mono,
    /// What the UI holds that it does not tell.
    held: Held,
    /// The tree the overlay shows, and what its nodes do.
    shown: Shown,
    /// The move that is out, and what follows it.
    moving: Option<Then>,
    /// The last move the session announced, until a refresh takes it.
    moved: Option<Moved>,
    /// The refresh that is out.
    refreshing: Option<Request>,
    /// A refresh asked for while one was out, or refused while a run was on.
    stale: Option<Request>,
}

impl Controller {
    /// A chat on a terminal of `config`'s size that has shown nothing yet.
    pub(crate) fn new(config: Config) -> Self {
        Self {
            ui: Ui::new(config),
            pacer: Pacer::new(FRAME_MS),
            mapper: Mapper::new(),
            run: None,
            queued: false,
            next: None,
            question: Question::default(),
            feeding: Feeding::Plain,
            quit: None,
            actions: Vec::new(),
            scratch: Vec::new(),
            shift: 0,
            last: Mono(0),
            held: Held::default(),
            shown: Shown::default(),
            moving: None,
            moved: None,
            refreshing: None,
            stale: None,
        }
    }

    /// Opens the chat: plays a reopened session's transcript, and asks for the tree (with the resume card when
    /// `resumed`).
    pub(crate) fn open(&mut self, replay: Replay, resumed: bool) {
        self.play(replay, Mono(0));
        self.refresh(Request {
            card: resumed,
            ..Request::default()
        });
    }

    /// Plays a transcript into the UI at `at` (an instant of the runtime's): its echoes and rows become scrollback, the
    /// sends and bells its replay makes are not acted on, and the clock moves on by its span.
    fn play(&mut self, replay: Replay, at: Mono) {
        let base = self.local(at).0;
        for message in replay.messages {
            let message = if let Msg::Tick { at } = message {
                Msg::Tick {
                    at: Mono(base.saturating_add(at.0)),
                }
            } else {
                message
            };
            drop(self.ui.apply(message));
        }
        self.shift = self.shift.saturating_add(replay.end.0.saturating_add(1));
        self.pacer.mark_dirty();
    }

    /// The UI's instant of the runtime's `at`.
    const fn local(&self, at: Mono) -> Mono {
        Mono(at.0.saturating_add(self.shift))
    }

    /// What the key router knows now.
    pub(crate) fn facts(&self) -> Facts {
        Facts {
            overlay: self.held.overlay,
            asking: self.question.shown,
            turn: match &self.run {
                None => Turn::Idle,
                Some(run) if run.cancelled => Turn::Cancelling,
                Some(_) => Turn::Running,
            },
        }
    }

    /// Moves the UI's clock to `now`, so whatever the next messages start is stamped with the time it starts; when
    /// something on screen moves and its tick is due, a frame is wanted.
    pub(crate) fn clock(&mut self, now: Mono) {
        self.last = now;
        let now = self.local(now);
        drop(self.ui.apply(Msg::Tick { at: now }));
        if self.pacer.tick_due(now, self.ui.tick_interval()) {
            self.pacer.ticked(now);
            self.pacer.mark_dirty();
        }
    }

    /// A message from the terminal: a key, a paste, a resize or a focus change.
    pub(crate) fn input(&mut self, message: Msg) {
        if let Msg::Key(key) = message {
            self.key(key);
        } else {
            if matches!(message, Msg::Paste { .. }) && !self.held.overlay && !self.question.shown {
                self.held.draft = true;
            }
            let effects = self.ui.apply(message);
            self.effects(effects);
        }
        self.pacer.mark_dirty();
    }

    /// A key, by the router's rule.
    fn key(&mut self, key: Key) {
        match keys::route(key, self.facts()) {
            Route::Ui(key) => {
                self.follow(key);
                let effects = self.ui.apply(Msg::Key(key));
                self.effects(effects);
            }
            // The overlay knows Enter alone: its Enter names the node, and the choice is made a retry here.
            Route::Retry => self.feed(Key::plain(KeyCode::Enter), Feeding::Retry),
            // The prompt knows allow and deny: its allow closes it, and the decision it sends is made an "always".
            Route::Always => self.feed(Key::char('y'), Feeding::Always),
            Route::Cancel => self.cancel(),
            Route::Queue => self.queued = true,
            Route::Quit => self.quit(Exit::Ok),
        }
    }

    /// Feeds the UI `key` standing for `feeding`.
    fn feed(&mut self, key: Key, feeding: Feeding) {
        self.follow(key);
        self.feeding = feeding;
        let effects = self.ui.apply(Msg::Key(key));
        self.effects(effects);
        self.feeding = Feeding::Plain;
    }

    /// Follows what `key`, about to go to the UI, does to what the UI holds to itself.
    fn follow(&mut self, key: Key) {
        let composer = !self.held.overlay && !self.question.shown;
        if composer && keys::writes(key) {
            self.held.draft = true;
        }
        // With no run on, the UI's Ctrl-C clears the composer, or quits when it is empty.
        if composer && !self.ui.state().is_running() && key == Key::ctrl('c') {
            self.held.draft = false;
        }
        self.held.overlay = keys::overlay_after(
            key,
            self.held.overlay,
            self.question.shown,
            !self.shown.snapshot.nodes.is_empty(),
        );
    }

    /// An event of the session.
    pub(crate) fn core(&mut self, event: &Event, now: Now) {
        let now = Now {
            mono: self.local(now.mono),
            ..now
        };
        if let (Event::RunStarted { .. }, Some(run)) = (event, self.run.as_mut()) {
            run.started = true;
        }
        if let Some(moved) = Moved::of(event) {
            self.moved = Some(moved);
        }
        let mut mapped = mem::take(&mut self.scratch);
        self.mapper.map(event, now, &mut mapped);
        for ui_event in mapped.drain(..) {
            match ui_event {
                UiEvent::ApprovalRequested { .. } => self.question.shown = true,
                // The UI closes its prompt at a turn's end or a refusal row; the keys follow what is on screen.
                UiEvent::TurnEnded | UiEvent::Refusal { .. } => self.question.shown = false,
                UiEvent::TurnStarted
                | UiEvent::TextDelta { .. }
                | UiEvent::ReasoningDelta { .. }
                | UiEvent::ToolStarted { .. }
                | UiEvent::ToolFinished { .. }
                | UiEvent::Wait { .. }
                | UiEvent::Usage { .. }
                | UiEvent::Forked { .. }
                | UiEvent::TreeChanged { .. }
                | UiEvent::Resumed { .. } => {}
            }
            let effects = self.ui.apply(Msg::Event(ui_event));
            self.effects(effects);
        }
        self.scratch = mapped;
        self.pacer.mark_dirty();
    }

    /// The approver's question has arrived: answer it now if the person already has.
    pub(crate) fn ask(&mut self, ask: Ask) {
        match self.question.early.take() {
            Some(decision) => answer(ask.reply, decision),
            None => self.question.reply = Some(ask.reply),
        }
    }

    /// The run is over and every event it sent has been read: its future returned `result`, or, `None`, it did not
    /// end in its grace after a cancel and was dropped.
    pub(crate) fn run_done(&mut self, result: Option<&Result<RunEnd, RunError>>) {
        let Some(run) = self.run.take() else {
            return;
        };
        self.question = Question::default();
        let mut events = Vec::new();
        match result {
            // Refused before the run began (busy, a journal that cannot be read): no event says so.
            Some(Err(error)) if !run.started => events.push(refusal_of(&Refusal::of(error))),
            Some(_) => {}
            None => events.push(UiEvent::Refusal {
                reason: "dropped: the run did not end after its cancel and was dropped".to_owned(),
                next_step: "the session's next message repairs its journal first".to_owned(),
            }),
        }
        // Whatever the events said, the turn is over on screen.
        events.push(UiEvent::TurnEnded);
        for event in events {
            let effects = self.ui.apply(Msg::Event(event));
            self.effects(effects);
        }
        let by_itself =
            !run.cancelled && matches!(result, Some(Ok(end)) if end.stop != Stop::Cancelled);
        let queued = mem::take(&mut self.queued) && by_itself && self.quit.is_none();
        if let Some(text) = self.next.take() {
            self.start(text);
        } else if queued {
            let effects = self.ui.apply(Msg::Key(Key::plain(KeyCode::Enter)));
            self.effects(effects);
        }
        self.refresh(Request::default());
        self.pacer.mark_dirty();
    }

    /// The move is over: its `head` entry is synced (`Ok`), or it was refused and nothing was written.
    pub(crate) fn move_done(&mut self, result: Result<(), SessionError>) {
        let Some(then) = self.moving.take() else {
            return;
        };
        match result {
            Ok(()) => {
                let moved = self.moved.take();
                self.refresh(Request {
                    moved,
                    card: false,
                    then: Some(then),
                });
            }
            Err(error) => {
                self.moved = None;
                let effects = self.ui.apply(Msg::Event(refusal_of(&Refusal::of(&error))));
                self.effects(effects);
                self.next_message();
            }
        }
        self.pacer.mark_dirty();
    }

    /// The tree is read again: the move it draws goes on screen, the overlay takes the tree, and what followed the move
    /// is done. A refresh refused while a run was on is asked again when it ends.
    pub(crate) fn refreshed(&mut self, result: Result<Refreshed, SessionError>) {
        let Some(request) = self.refreshing.take() else {
            return;
        };
        match result {
            Ok(refreshed) => self.take_tree(refreshed, request.then),
            Err(SessionError::Busy { .. }) => {
                self.stale = Some(match self.stale.take() {
                    Some(stale) => request.merge(stale),
                    None => request,
                });
            }
            Err(error) => {
                let effects = self.ui.apply(Msg::Event(refusal_of(&Refusal::of(&error))));
                self.effects(effects);
            }
        }
        if self.run.is_none()
            && let Some(stale) = self.stale.take()
        {
            self.refresh(stale);
        }
        self.next_message();
        self.pacer.mark_dirty();
    }

    /// A job was dropped at the end of its grace: the run's end is drawn; a move or a refresh is forgotten.
    pub(crate) fn dropped(&mut self) {
        if self.run.is_some() {
            self.run_done(None);
        } else {
            self.moving = None;
            self.refreshing = None;
        }
    }

    /// Puts a refresh's tree on screen and does what followed the move.
    fn take_tree(&mut self, refreshed: Refreshed, then: Option<Then>) {
        if let Some(drawn) = refreshed.drawn {
            // The rule first: the turns the replay draws are the ones past it.
            if let Some(rule) = drawn.rule {
                drop(self.ui.apply(Msg::Event(rule)));
            }
            if !drawn.replay.messages.is_empty() {
                if self.held.draft {
                    // The replay echoes each message through the composer, which may hold the person's text.
                    drop(self.ui.apply(Msg::Event(UiEvent::Refusal {
                        reason: "not_shown: the turns past the fork are not drawn while the composer may hold text"
                            .to_owned(),
                        next_step: "send or clear the message, then reopen the session to read them".to_owned(),
                    })));
                } else {
                    self.play(drawn.replay, self.last);
                }
            }
        }
        let card = refreshed.card.into_iter();
        let changed = UiEvent::TreeChanged {
            tree: refreshed.shown.snapshot.clone(),
        };
        for event in card.chain([changed]) {
            drop(self.ui.apply(Msg::Event(event)));
        }
        self.shown = refreshed.shown;
        match then {
            Some(Then::Edit(text)) => {
                self.held.draft = true;
                drop(self.ui.apply(Msg::Paste { text }));
            }
            Some(Then::Resume) => self.begin(None),
            Some(Then::Stand) | None => {}
        }
    }

    /// Starts the message sent while a move or its refresh was out, once neither is.
    fn next_message(&mut self) {
        if self.run.is_none()
            && !self.holds()
            && let Some(text) = self.next.take()
        {
            self.start(text);
        }
    }

    /// Whether a message sent now waits: a move, or the refresh that draws one, is out.
    fn holds(&self) -> bool {
        self.moving.is_some()
            || self.refreshing.as_ref().is_some_and(Request::holds)
            || self.stale.as_ref().is_some_and(Request::holds)
    }

    /// Asks for a refresh, or for one after the refresh that is out; a refresh asked earlier and not yet sent goes with
    /// it.
    fn refresh(&mut self, request: Request) {
        let request = match self.stale.take() {
            Some(stale) => stale.merge(request),
            None => request,
        };
        if self.refreshing.is_some() || self.run.is_some() {
            self.stale = Some(request);
            return;
        }
        self.actions.push(Action::Refresh {
            moved: request.moved.clone(),
            card: request.card,
        });
        self.refreshing = Some(request);
    }

    /// The person chose node `node` in the overlay (`retry`: with `r`).
    fn choose(&mut self, node: NodeId, retry: bool) {
        let Some(choice) = self.shown.choices.get(&node) else {
            // The node the conversation is at: there is nowhere to go.
            return;
        };
        let busy = self.run.is_some() || self.moving.is_some() || self.refreshing.is_some();
        let name = self.shown.unused.clone();
        let (action, then) = match (retry, &choice.target, choice.retry, name) {
            (_, _, _, _) if busy => (None, None),
            (true, _, Some(at), Some(name)) => {
                (Some(Action::Branch { at, name }), Some(Then::Resume))
            }
            (false, Target::Switch(head), _, _) => (
                Some(Action::Switch { head: head.clone() }),
                Some(Then::Stand),
            ),
            (false, Target::Branch(at), _, Some(name)) => {
                (Some(Action::Branch { at: *at, name }), Some(Then::Stand))
            }
            (false, Target::Edit { at, text }, _, Some(name)) => (
                Some(Action::Branch { at: *at, name }),
                Some(Then::Edit(text.clone())),
            ),
            (true, _, None, _) | (_, _, _, None) => (None, None),
        };
        match (action, then) {
            (Some(action), Some(then)) => {
                self.actions.push(action);
                self.moving = Some(then);
            }
            _ => self.actions.push(Action::Bytes(b"\x07".to_vec())),
        }
    }

    /// A signal asked the chat to end with `exit`.
    pub(crate) fn signal(&mut self, exit: Exit) {
        self.quit(exit);
    }

    /// The bytes of a frame, when one is due at `now` and the screen changed.
    pub(crate) fn frame(&mut self, now: Mono) -> Option<Vec<u8>> {
        let now = self.local(now);
        if !self.pacer.frame_due(now) {
            return None;
        }
        let bytes = self.ui.render();
        self.pacer.presented(now);
        (!bytes.is_empty()).then_some(bytes)
    }

    /// Milliseconds until a frame or a tick is due; `None` waits for input alone.
    pub(crate) fn wait(&self, now: Mono) -> Option<u64> {
        self.pacer.wait(self.local(now), self.ui.tick_interval())
    }

    /// What the runtime must do, in order; each is returned once.
    pub(crate) fn actions(&mut self) -> Vec<Action> {
        mem::take(&mut self.actions)
    }

    /// The exit the chat ends with, once it is asked to end and no run is on.
    pub(crate) fn ending(&self) -> Option<Exit> {
        self.quit.filter(|_| self.run.is_none())
    }

    /// The last bytes: the frame of what changed since the last one, then the UI's own end (the cursor below the
    /// live region, the region cleared).
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let mut bytes = self.ui.render();
        bytes.extend(self.ui.finish());
        bytes
    }

    /// Acts on what the UI asked for.
    fn effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Submit { text } => {
                    self.held.draft = false;
                    if self.run.is_some() || self.holds() {
                        self.next = Some(text);
                    } else {
                        self.start(text);
                    }
                }
                Effect::Interrupt => self.cancel(),
                Effect::Decide { allow, .. } => {
                    let decision = match (allow, self.feeding == Feeding::Always) {
                        (true, true) => Decision::AllowAlways,
                        (true, false) => Decision::AllowOnce,
                        (false, _) => Decision::RejectOnce {
                            why: REJECTED.to_owned(),
                        },
                    };
                    self.decide(decision);
                }
                Effect::SwitchTo { node } => self.choose(node, self.feeding == Feeding::Retry),
                Effect::Copy { text } => self.actions.push(Action::Bytes(copy_to_clipboard(&text))),
                Effect::Bell => self.actions.push(Action::Bytes(b"\x07".to_vec())),
                Effect::Quit => self.quit(Exit::Ok),
            }
        }
    }

    /// Starts a run of `text`.
    fn start(&mut self, text: String) {
        self.begin(Some(text));
    }

    /// Starts a run: a prompt of `text`, or, `None`, the active path's last request sent again.
    fn begin(&mut self, text: Option<String>) {
        let cancel = CancellationToken::new();
        self.run = Some(Run {
            cancel: cancel.clone(),
            cancelled: false,
            started: false,
        });
        self.actions.push(match text {
            Some(text) => Action::Prompt { text, cancel },
            None => Action::Resume { cancel },
        });
    }

    /// Fires the running turn's token; a queued message stays in the composer, unsent (the run does not end by
    /// itself, so its end sends nothing).
    fn cancel(&mut self) {
        if let Some(run) = self.run.as_mut() {
            run.cancel.cancel();
            run.cancelled = true;
        }
    }

    /// Asks the chat to end with `exit` (the first reason given stands), cancelling the run first.
    fn quit(&mut self, exit: Exit) {
        self.quit.get_or_insert(exit);
        self.cancel();
    }

    /// The person decided the open question.
    fn decide(&mut self, decision: Decision) {
        self.question.shown = false;
        match self.question.reply.take() {
            Some(reply) => answer(reply, decision),
            None => self.question.early = Some(decision),
        }
    }
}

/// Sends `decision` to the approver. A reply whose receiver is gone was withdrawn: the run's token fired or its
/// future was dropped, and the gate answers the call itself (design §6.2), so there is no one left to tell.
fn answer(reply: oneshot::Sender<Decision>, decision: Decision) {
    match reply.send(decision) {
        Ok(()) | Err(_) => {}
    }
}

#[cfg(test)]
mod tests;
