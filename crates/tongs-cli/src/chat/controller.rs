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

use std::mem;

use tokio::sync::oneshot;
use tongs_core::engine::CancellationToken;
use tongs_core::events::{Event, Refusal};
use tongs_core::run::{RunEnd, RunError, Stop};
use tongs_core::tools::Decision;
use tongs_tui::{Config, Effect, Key, KeyCode, Mono, Msg, Pacer, Ui, UiEvent, copy_to_clipboard};

use super::approver::Ask;
use super::keys::{self, Facts, Route};
use super::map::{Mapper, Now, refusal_of};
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
    /// Write these bytes outside a frame: the bell, a clipboard copy.
    Bytes(Vec<u8>),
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
    /// The decision being made is an "always".
    always: bool,
    /// The chat ends with this exit once no run is on.
    quit: Option<Exit>,
    /// What the runtime must do.
    actions: Vec<Action>,
    /// The UI events of the event being mapped; kept to reuse its room.
    scratch: Vec<UiEvent>,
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
            always: false,
            quit: None,
            actions: Vec::new(),
            scratch: Vec::new(),
        }
    }

    /// Plays a restored transcript into the UI: its echoes and rows become scrollback, and the sends and bells its
    /// replay makes are not acted on.
    pub(crate) fn restore(&mut self, messages: Vec<Msg>) {
        for message in messages {
            drop(self.ui.apply(message));
        }
        self.pacer.mark_dirty();
    }

    /// What the key router knows now.
    pub(crate) fn facts(&self) -> Facts {
        Facts {
            asking: self.question.shown,
            running: self.run.is_some(),
            cancelling: self.run.as_ref().is_some_and(|run| run.cancelled),
        }
    }

    /// Moves the UI's clock to `now`, so whatever the next messages start is stamped with the time it starts; when
    /// something on screen moves and its tick is due, a frame is wanted.
    pub(crate) fn clock(&mut self, now: Mono) {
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
            let effects = self.ui.apply(message);
            self.effects(effects);
        }
        self.pacer.mark_dirty();
    }

    /// A key, by the router's rule.
    fn key(&mut self, key: Key) {
        match keys::route(key, self.facts()) {
            Route::Ui(key) => {
                let effects = self.ui.apply(Msg::Key(key));
                self.effects(effects);
            }
            Route::Always => {
                // The UI's prompt knows allow and deny; its allow closes it, and the decision it sends is made an
                // "always" here.
                self.always = true;
                let effects = self.ui.apply(Msg::Key(Key::char('y')));
                self.effects(effects);
                self.always = false;
            }
            Route::Cancel => self.cancel(),
            Route::Queue => self.queued = true,
            Route::Quit => self.quit(Exit::Ok),
        }
    }

    /// An event of the session.
    pub(crate) fn core(&mut self, event: &Event, now: Now) {
        if let (Event::RunStarted { .. }, Some(run)) = (event, self.run.as_mut()) {
            run.started = true;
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
        self.pacer.mark_dirty();
    }

    /// A signal asked the chat to end with `exit`.
    pub(crate) fn signal(&mut self, exit: Exit) {
        self.quit(exit);
    }

    /// The bytes of a frame, when one is due at `now` and the screen changed.
    pub(crate) fn frame(&mut self, now: Mono) -> Option<Vec<u8>> {
        if !self.pacer.frame_due(now) {
            return None;
        }
        let bytes = self.ui.render();
        self.pacer.presented(now);
        (!bytes.is_empty()).then_some(bytes)
    }

    /// Milliseconds until a frame or a tick is due; `None` waits for input alone.
    pub(crate) fn wait(&self, now: Mono) -> Option<u64> {
        self.pacer.wait(now, self.ui.tick_interval())
    }

    /// What the runtime must do, in order; each is returned once.
    pub(crate) fn actions(&mut self) -> Vec<Action> {
        mem::take(&mut self.actions)
    }

    /// The exit the chat ends with, once it is asked to end and no run is on.
    pub(crate) fn ending(&self) -> Option<Exit> {
        self.quit.filter(|_| self.run.is_none())
    }

    /// Whether a run is on.
    pub(crate) fn running(&self) -> bool {
        self.run.is_some()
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
                    if self.run.is_some() {
                        self.next = Some(text);
                    } else {
                        self.start(text);
                    }
                }
                Effect::Interrupt => self.cancel(),
                Effect::Decide { allow, .. } => {
                    let decision = match (allow, self.always) {
                        (true, true) => Decision::AllowAlways,
                        (true, false) => Decision::AllowOnce,
                        (false, _) => Decision::RejectOnce {
                            why: REJECTED.to_owned(),
                        },
                    };
                    self.decide(decision);
                }
                // The tree overlay opens only on a tree the core sent; stage 1 sends none, so no switch comes.
                Effect::SwitchTo { .. } => {}
                Effect::Copy { text } => self.actions.push(Action::Bytes(copy_to_clipboard(&text))),
                Effect::Bell => self.actions.push(Action::Bytes(b"\x07".to_vec())),
                Effect::Quit => self.quit(Exit::Ok),
            }
        }
    }

    /// Starts a run of `text`.
    fn start(&mut self, text: String) {
        let cancel = CancellationToken::new();
        self.run = Some(Run {
            cancel: cancel.clone(),
            cancelled: false,
            started: false,
        });
        self.actions.push(Action::Prompt { text, cancel });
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
