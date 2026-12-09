//! The chat without its I/O: the UI, the frame pacer, the event mapping, the run's token and the open question, and
//! the rules that join them. The runtime ([`super::runtime`]) feeds it what arrives (a key, a core event, a question
//! from the approver, the end of a run, a signal) and carries out what it asks (start a prompt, write bytes, draw a
//! frame); everything that decides is here, where a test drives it without a terminal.
//!
//! - **Keys** go to the UI, which owns the composer, the prompt's three answers, the queue and the stop; the chat
//!   keeps two of its own ([`super::keys::route`]): `r` in the tree, and a second Ctrl-C while a cancel lands.
//! - **A question** is shown by the core's `ApprovalRequested` event and answered through the approver's one-shot
//!   reply; the two arrive on different channels, so a decision made before the reply is there waits for it.
//! - **One end a run.** The UI's turn is the run: each request's end is a `Usage`, and the run's end is the one
//!   `TurnEnded` (or a refusal row) its events send; the run's own end draws one only when they sent none. A message
//!   the person queued is the UI's: its `Submit` comes back from that `TurnEnded`, and starts once the run is over. A
//!   refusal row the run outlives (an unreadable call, lost events) ends the UI's turn, so the turn is shown again
//!   after it: the run stays stoppable and a message sent meanwhile is queued, not sent beside it.
//! - **Quitting** cancels the run first and ends the chat only when the run has ended, so the journal is whole.
//! - **Frames**: every message marks the screen dirty, and a frame is drawn at most once per [`FRAME_MS`]: a burst of
//!   deltas or keys costs one frame.
//! - **The tree** is read again after every run and after a move that stands somewhere (a refresh, off the loop's
//!   thread: prices are a walk of the whole journal); one refresh is out at a time, and one asked for meanwhile
//!   follows it. A move (switch, branch) starts only with no run, move or refresh out. An edit or a retry runs at once
//!   on the head its move made; a switch or a branch waits for the refresh that draws it (the UI's switch line, then
//!   the path it went to past where it parts from the one on screen), and a message sent meanwhile waits with it.
//! - **Other sessions** (Ctrl-O): the list is read with nothing out and opens unless a run started meanwhile; Enter
//!   opens the chosen session in place of this one (its header, transcript and resume card, as `--session` draws
//!   them), and a refusal leaves this one as it was. What the terminal sends while it opens waits for it, so a message
//!   typed meanwhile follows the opened transcript and goes to the opened session. The chat remembers whose request it sent the engine last: once
//!   that is another session's, the open session's floors are gone ([`super::tree::elsewhere`]).
//! - **The clock**: the UI's instants are the runtime's plus a shift that grows by each replayed transcript's span, so
//!   a transcript played into the live UI keeps its own durations and the clock never goes back.
//! - **What a move cost**: a move that is done (a switch, a branch, an edit, a retry) or a session opened again with
//!   its resume card owes one row: the next request's re-read from its own counts, beside the bound the screen quoted
//!   for the move (the switch line's, the resume card's; none for a fork rule). The next request's end pays it, with
//!   counts or without.

use std::mem;

use tokio::sync::oneshot;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::HeadName;
use tongs_core::events::{Event, Refusal};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::run::{RunEnd, RunError, SessionError};
use tongs_core::tools::Decision;
use tongs_tui::{
    Config, Decision as UiDecision, Effect, Key, KeyCode, Mono, MoveKind, Msg, NodeId, Pacer,
    SessionId as CardId, Stop, Tokens, Ui, UiEvent, copy_to_clipboard,
};

use super::approver::Ask;
use super::keys::{self, Facts, Route, Turn};
use super::listing::Listing;
use super::map::{Mapper, Now, move_read_event, refusal_of};
use super::restore::Replay;
use super::tree::{Moved, Refreshed, Shown, Target, elsewhere, kept};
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
        /// Whether the engine may still hold what the journal says (else every floor is gone).
        held: bool,
    },
    /// Read the saved sessions but `current` for the list.
    List {
        /// The session open now, which the list leaves out.
        current: SessionId,
        /// The session whose request the chat sent the engine last, if any.
        sent: Option<SessionId>,
    },
    /// Open `session` in place of the one open now (`Harness::open_session_with`), with its transcript.
    Open {
        /// The session.
        session: SessionId,
    },
    /// Write these bytes outside a frame: the bell, a clipboard copy.
    Bytes(Vec<u8>),
}

/// What follows a move.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Then {
    /// The person stands at the new place: the tree read after the move draws it.
    Stand,
    /// An edit: the UI drew its fork rule and the text; the text is sent on the new head.
    Send(String),
    /// A retry: the fork rule from `from_turn` is drawn and the request sent again.
    Resume {
        /// The turn the retried request ended in.
        from_turn: u32,
    },
}

/// The row a move owes: the move's word and the bound the screen quoted for it (`None`: it quoted none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Owed {
    what: MoveKind,
    quoted: Option<Tokens>,
}

/// What the person sent that waits for the run, the move or the refresh that is out.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Next {
    /// A message (the UI echoed it and shows it running).
    Prompt(String),
    /// An edit of `node`'s prompt to `text` (the UI drew its fork rule and the text).
    Edit {
        /// The node whose prompt was edited.
        node: NodeId,
        /// The edited prompt.
        text: String,
    },
}

/// A refresh asked for.
#[derive(Debug, Default)]
struct Request {
    /// The move it draws.
    moved: Option<Moved>,
    /// Whether it shows the resume card.
    card: bool,
}

impl Request {
    /// Whether a message sent now waits for this refresh: it draws a move.
    const fn holds(&self) -> bool {
        self.moved.is_some()
    }

    /// This request and `later` as one: the later move wins, a card asked by either stays.
    fn merge(self, later: Self) -> Self {
        Self {
            moved: later.moved.or(self.moved),
            card: self.card || later.card,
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
    /// The approver's reply, once its ask has arrived.
    reply: Option<oneshot::Sender<Decision>>,
    /// A decision made before the reply arrived.
    early: Option<Decision>,
}

/// What the chat opens with.
#[derive(Debug)]
pub(crate) struct Opening {
    /// The session.
    pub(crate) session: SessionId,
    /// The header: the model, the engine, the work folder.
    pub(crate) opened: UiEvent,
    /// The person's home folder, which folders on approval cards are written under as `~`.
    pub(crate) home: Option<String>,
    /// A reopened session's transcript; empty for a new one.
    pub(crate) replay: Replay,
    /// The session was reopened: its resume card is shown.
    pub(crate) resumed: bool,
}

/// The chat's state and rules.
#[derive(Debug)]
pub(crate) struct Controller {
    ui: Ui,
    pacer: Pacer,
    mapper: Mapper,
    /// The run that is on.
    run: Option<Run>,
    /// What the person sent that waits.
    next: Option<Next>,
    /// The open question.
    question: Question,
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
    /// The tree the overlay shows, and what its nodes do.
    shown: Shown,
    /// The tip of the path on screen, as the last refresh read it: where a move starts from.
    tip: Option<EntryId>,
    /// The move that is out, and what follows it.
    moving: Option<Then>,
    /// The row the move that is out owes once it is done (the next move's start replaces it).
    owing: Option<Owed>,
    /// The row a done move owes: the next request's end draws it.
    paying: Option<Owed>,
    /// The last move the session announced, until its job returns.
    moved: Option<Moved>,
    /// The refresh that is out.
    refreshing: Option<Request>,
    /// A refresh asked for while one was out, or refused while a run was on.
    stale: Option<Request>,
    /// The header the chat opened with, drawn again above a session opened from the list.
    header: Option<UiEvent>,
    /// The person's home folder, which folders on approval cards are written under as `~`.
    home: Option<String>,
    /// The session open now.
    current: Option<SessionId>,
    /// The session whose request the chat sent the engine last: the engine holds no other session's floor.
    sent: Option<SessionId>,
    /// The session of each card of the last list, by card id.
    listed: Vec<SessionId>,
    /// The list's read is out.
    listing: bool,
    /// A session chosen in the list is being opened.
    opening: bool,
    /// What the terminal sent while a session opened: handed to the UI once it is in, so a message typed meanwhile is
    /// drawn below the opened session's transcript and sent to it.
    waiting: Vec<Msg>,
}

impl Controller {
    /// A chat on a terminal of `config`'s size that has shown nothing yet.
    pub(crate) fn new(config: Config) -> Self {
        Self {
            ui: Ui::new(config),
            pacer: Pacer::new(FRAME_MS),
            mapper: Mapper::new(None),
            run: None,
            next: None,
            question: Question::default(),
            quit: None,
            actions: Vec::new(),
            scratch: Vec::new(),
            shift: 0,
            last: Mono(0),
            shown: Shown::default(),
            tip: None,
            moving: None,
            owing: None,
            paying: None,
            moved: None,
            refreshing: None,
            stale: None,
            header: None,
            home: None,
            current: None,
            sent: None,
            listed: Vec::new(),
            listing: false,
            opening: false,
            waiting: Vec::new(),
        }
    }

    /// Opens the chat: the header, a reopened session's transcript, and the tree asked for (with the resume card for
    /// a reopened session).
    pub(crate) fn open(&mut self, opening: Opening) {
        self.home = opening.home;
        self.header = Some(opening.opened);
        self.enter(opening.session, opening.replay, opening.resumed, Mono(0));
    }

    /// Draws `session` as open: the header, its transcript played at `at`, and its tree asked for (with the resume
    /// card for a reopened one). The one way in for the session the chat starts with and one chosen in the list.
    fn enter(&mut self, session: SessionId, replay: Replay, resumed: bool, at: Mono) {
        self.current = Some(session);
        self.mapper = Mapper::new(self.home.clone());
        if let Some(header) = self.header.clone() {
            self.show(header);
        }
        self.play(replay, at);
        self.refresh(Request {
            card: resumed,
            ..Request::default()
        });
    }

    /// Plays a transcript into the UI at `at` (an instant of the runtime's): its rows become scrollback, the sends and
    /// bells its replay makes are not acted on (no run is on while one plays, so the UI holds no queued message to
    /// send), and the clock moves on by its span.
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
            tree: self.ui.tree_selection(),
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
        if self.opening {
            self.waiting.push(message);
            return;
        }
        let route = match &message {
            Msg::Key(key) => keys::route(*key, self.facts()),
            Msg::Event(_)
            | Msg::Paste { .. }
            | Msg::Resize { .. }
            | Msg::Tick { .. }
            | Msg::Focus { .. } => Route::Ui,
        };
        match route {
            Route::Ui => {
                let effects = self.ui.apply(message);
                self.effects(effects);
            }
            Route::Retry(node) => {
                // The tree is open (the route read its selection): Esc closes it and decides nothing.
                drop(self.ui.apply(Msg::Key(Key::plain(KeyCode::Esc))));
                self.retry(node);
            }
            Route::Quit => self.quit(Exit::Ok),
        }
        self.pacer.mark_dirty();
    }

    /// Applies one UI event and acts on what it asks.
    fn show(&mut self, event: UiEvent) {
        let effects = self.ui.apply(Msg::Event(event));
        self.effects(effects);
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
        if let Some(moved) = Moved::of(event, self.tip) {
            self.moved = Some(match moved {
                Moved::Branched { price, from } if !self.held() => Moved::Branched {
                    price: elsewhere(price),
                    from,
                },
                moved @ (Moved::Branched { .. } | Moved::Switched { .. }) => moved,
            });
        }
        // The first request's end after a move pays its row, from that request's own counts or with none. Lost events
        // may have held that end: a later request never stands in for it.
        if matches!(event, Event::Lagged { .. }) {
            self.paying = None;
        }
        let read = if let Event::TurnEnded { usage, .. } = event {
            self.paying
                .take()
                .and_then(|owed| move_read_event(owed.what, owed.quoted, usage))
        } else {
            None
        };
        let mut mapped = mem::take(&mut self.scratch);
        self.mapper.map(event, now, &mut mapped);
        mapped.extend(read);
        // A refusal row ends the UI's turn, but an unreadable call or lost events do not end the core's run: it asks
        // the model again. The turn goes on on screen too, so Esc still stops it and Enter still queues.
        let survives = self.run.is_some()
            && !matches!(event, Event::RunEnded { .. } | Event::RunFailed { .. })
            && mapped
                .iter()
                .any(|ui_event| matches!(ui_event, UiEvent::Refusal { .. }));
        for ui_event in mapped.drain(..) {
            self.show(ui_event);
        }
        if survives {
            self.show(UiEvent::TurnStarted);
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
        match result {
            // Refused before the run began (busy, a journal that cannot be read): no event says so.
            Some(Err(error)) if !run.started => self.show(refusal_of(&Refusal::of(error))),
            Some(_) => {}
            None => self.show(UiEvent::Refusal {
                reason: "dropped: the run did not end after its cancel and was dropped".to_owned(),
                next_step: "the session's next message repairs its journal first".to_owned(),
            }),
        }
        // The UI's turn ends once: by the run's own events, else here. A UI that runs a message it sent meanwhile (a
        // queued one) is past this run's end already.
        if self.next.is_none() && self.ui.state().is_running() {
            let stop = if run.cancelled {
                Stop::Cancelled
            } else {
                Stop::Done
            };
            self.show(UiEvent::TurnEnded { stop });
        }
        self.next_message();
        self.refresh(Request::default());
        self.pacer.mark_dirty();
    }

    /// The move is over: its `head` entry is synced (`Ok`), or it was refused and nothing was written.
    pub(crate) fn move_done(&mut self, result: Result<(), SessionError>) {
        let Some(then) = self.moving.take() else {
            return;
        };
        let moved = self.moved.take();
        let owed = self.owing.take();
        if result.is_ok() {
            self.paying = owed;
        }
        match (result, then) {
            (Ok(()), Then::Stand) => self.refresh(Request { moved, card: false }),
            (Ok(()), Then::Send(text)) => self.begin(Some(text)),
            (Ok(()), Then::Resume { from_turn }) => {
                let kept_tokens = match &moved {
                    Some(Moved::Branched { price, .. }) => kept(price),
                    Some(Moved::Switched { .. }) | None => None,
                };
                self.show(UiEvent::Forked {
                    from_turn,
                    kept_tokens,
                });
                self.begin(None);
            }
            // A refusal row; for an edit, it also ends the turn the UI showed for the text it drew, and the breadcrumb
            // that went ahead to its branch comes back to the tree as it is.
            (Err(error), then) => {
                if matches!(then, Then::Send(_)) {
                    self.show(UiEvent::TreeChanged {
                        tree: self.shown.snapshot.clone(),
                    });
                }
                self.show(refusal_of(&Refusal::of(&error)));
            }
        }
        self.next_message();
        self.pacer.mark_dirty();
    }

    /// The tree is read again: the overlay takes the tree, and what the move does on screen is drawn. A refresh
    /// refused while a run was on is asked again when it ends.
    pub(crate) fn refreshed(&mut self, result: Result<Refreshed, SessionError>) {
        let Some(request) = self.refreshing.take() else {
            return;
        };
        match result {
            Ok(refreshed) => self.take_tree(refreshed),
            Err(SessionError::Busy { .. }) => {
                self.stale = Some(match self.stale.take() {
                    Some(stale) => request.merge(stale),
                    None => request,
                });
            }
            Err(error) => self.show(refusal_of(&Refusal::of(&error))),
        }
        if self.run.is_none()
            && let Some(stale) = self.stale.take()
        {
            self.refresh(stale);
        }
        self.next_message();
        self.pacer.mark_dirty();
    }

    /// The saved sessions are read: the list opens with them, unless a run, a move or a refresh started meanwhile
    /// (the list would take its keys), when the bell rings; a journal that could not be read is counted on a row.
    pub(crate) fn listed(&mut self, result: Result<Listing, SessionError>) {
        if !mem::take(&mut self.listing) {
            return;
        }
        match result {
            Ok(_) if self.busy() => self.bell(),
            Ok(listing) => {
                if listing.unreadable > 0 {
                    self.show(UiEvent::Refusal {
                        reason: format!(
                            "unreadable_sessions: {} saved {} could not be read",
                            listing.unreadable,
                            if listing.unreadable == 1 {
                                "session"
                            } else {
                                "sessions"
                            }
                        ),
                        next_step: "`tongs sessions list` names each and why".to_owned(),
                    });
                }
                self.listed = listing.ids;
                self.show(UiEvent::SessionsListed {
                    sessions: listing.cards,
                });
            }
            Err(error) => self.show(refusal_of(&Refusal::of(&error))),
        }
        self.pacer.mark_dirty();
    }

    /// The session chosen in the list is open (`Ok`: its id and transcript; the runtime holds it now), or it was
    /// refused and the one open stays as it was. What belonged to the session left goes: its tree, its question.
    pub(crate) fn opened(&mut self, result: Result<(SessionId, Replay), SessionError>) {
        if !mem::take(&mut self.opening) {
            return;
        }
        match result {
            Ok((session, replay)) => {
                self.question = Question::default();
                self.shown = Shown::default();
                self.tip = None;
                self.moved = None;
                self.paying = None;
                self.stale = None;
                self.listed.clear();
                self.enter(session, replay, true, self.last);
            }
            Err(error) => self.show(refusal_of(&Refusal::of(&error))),
        }
        for message in mem::take(&mut self.waiting) {
            self.input(message);
        }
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

    /// Puts a refresh's tree on screen: the resume card first (it starts the UI's tree, title and context afresh),
    /// the tree (on a switch or a branch, the UI's switch line), the path a switch went to, then the title and the
    /// context.
    fn take_tree(&mut self, refreshed: Refreshed) {
        if let Some(card) = refreshed.card {
            // A reopened session owes the row too, beside the bound its card printed (none when it printed
            // "engine state unknown").
            if let UiEvent::Resumed {
                warm, will_reread, ..
            } = &card
            {
                self.paying = Some(Owed {
                    what: MoveKind::Resume,
                    quoted: warm.and(*will_reread),
                });
            }
            self.show(card);
        }
        self.show(UiEvent::TreeChanged {
            tree: refreshed.shown.snapshot.clone(),
        });
        if let Some(replay) = refreshed.replay
            && !replay.messages.is_empty()
        {
            self.play(replay, self.last);
        }
        if !refreshed.title.is_empty() {
            self.show(UiEvent::SessionTitled {
                title: refreshed.title,
            });
        }
        if let Some(used) = refreshed.used {
            self.show(UiEvent::Context { used, window: None });
        }
        self.shown = refreshed.shown;
        self.tip = refreshed.tip;
    }

    /// Starts what the person sent while a run, a move or its refresh was out, once nothing it waits for is.
    fn next_message(&mut self) {
        if self.run.is_some() || self.holds() || self.quit.is_some() {
            return;
        }
        match self.next.take() {
            Some(Next::Prompt(text)) => self.begin(Some(text)),
            Some(Next::Edit { node, text }) if self.refreshing.is_some() => {
                self.next = Some(Next::Edit { node, text });
            }
            Some(Next::Edit { node, text }) => self.edit(node, text),
            None => {}
        }
    }

    /// Whether a message sent now waits: a move, or the refresh that draws one, is out.
    fn holds(&self) -> bool {
        self.moving.is_some()
            || self.refreshing.as_ref().is_some_and(Request::holds)
            || self.stale.as_ref().is_some_and(Request::holds)
    }

    /// Whether a move, the list or an opening cannot start now: a run, a move, a refresh or an opening is out.
    const fn busy(&self) -> bool {
        self.run.is_some() || self.moving.is_some() || self.refreshing.is_some() || self.opening
    }

    /// Whether the engine may still hold what the open session's journal says: the chat sent it no other session's
    /// request.
    fn held(&self) -> bool {
        self.sent.is_none() || self.sent == self.current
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
            held: self.held(),
        });
        self.refreshing = Some(request);
    }

    /// Starts a move and remembers what follows it and the row it owes.
    fn start_move(&mut self, action: Action, then: Then, owed: Owed) {
        self.actions.push(action);
        self.moving = Some(then);
        self.owing = Some(owed);
    }

    /// Rings the bell: a key the chat cannot act on now.
    fn bell(&mut self) {
        self.actions.push(Action::Bytes(b"\x07".to_vec()));
    }

    /// Enter on `node` in the tree: go there.
    fn go(&mut self, node: NodeId) {
        if node == self.shown.snapshot.active {
            // The node the conversation is at: there is nowhere to go.
            return;
        }
        let target = self
            .shown
            .choices
            .get(&node)
            .map(|choice| choice.target.clone());
        let quoted = self.quoted(node);
        match (target, self.shown.unused.clone()) {
            _ if self.busy() => self.bell(),
            (Some(Target::Switch(head)), _) => {
                let owed = Owed {
                    what: MoveKind::Switch,
                    quoted,
                };
                self.start_move(Action::Switch { head }, Then::Stand, owed);
            }
            (Some(Target::Branch(at)), Some(name)) => {
                let owed = Owed {
                    what: MoveKind::Branch,
                    quoted,
                };
                self.start_move(Action::Branch { at, name }, Then::Stand, owed);
            }
            (Some(Target::Branch(_)), None) | (None, _) => self.bell(),
        }
    }

    /// The bound the switch line will quote for a move to `node`: its price in the tree on screen, which the UI's line
    /// reads too. `None` where no line is drawn (a node one step past where the conversation is) or it quotes none.
    fn quoted(&self, node: NodeId) -> Option<Tokens> {
        let tree = &self.shown.snapshot;
        tree.nodes
            .iter()
            .find(|candidate| candidate.id == node)
            .filter(|to| to.parent != Some(tree.active))
            .and_then(|to| to.price.reread)
    }

    /// An edit of `node`'s prompt to `text`: a new head where the turn's messages began, and the text sent there. The
    /// UI drew the fork rule and the text and shows the turn running; with a run, a move or a refresh out it waits,
    /// and with nowhere to branch the turn ends with a refusal row.
    fn edit(&mut self, node: NodeId, text: String) {
        if self.busy() {
            self.next = Some(Next::Edit { node, text });
            return;
        }
        let at = self.shown.choices.get(&node).and_then(|choice| choice.edit);
        match (at, self.shown.unused.clone()) {
            (Some(at), Some(name)) => {
                let owed = Owed {
                    what: MoveKind::Branch,
                    quoted: None,
                };
                self.start_move(Action::Branch { at, name }, Then::Send(text), owed);
            }
            (None, _) | (_, None) => self.show(UiEvent::Refusal {
                reason: "no_branch: the turn cannot be branched before its message".to_owned(),
                next_step: "send the text as a new message".to_owned(),
            }),
        }
    }

    /// `r` on `node` in the tree: retry its answer.
    fn retry(&mut self, node: NodeId) {
        let retry = self
            .shown
            .choices
            .get(&node)
            .and_then(|choice| choice.retry);
        match (retry, self.shown.unused.clone()) {
            _ if self.busy() => self.bell(),
            (Some((at, from_turn)), Some(name)) => {
                let owed = Owed {
                    what: MoveKind::Retry,
                    quoted: None,
                };
                self.start_move(
                    Action::Branch { at, name },
                    Then::Resume { from_turn },
                    owed,
                );
            }
            (None, _) | (_, None) => self.bell(),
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
                    if self.run.is_some() || self.holds() {
                        self.next = Some(Next::Prompt(text));
                    } else {
                        self.begin(Some(text));
                    }
                }
                Effect::Edit { node, text } => self.edit(node, text),
                Effect::Interrupt => self.interrupt(),
                Effect::Decide { decision, .. } => self.decide(match decision {
                    UiDecision::AllowOnce => Decision::AllowOnce,
                    UiDecision::AllowAlways => Decision::AllowAlways,
                    UiDecision::Reject => Decision::RejectOnce {
                        why: REJECTED.to_owned(),
                    },
                }),
                Effect::SwitchTo { node } => self.go(node),
                Effect::ListSessions => self.list(),
                Effect::Resume { session } => self.resume(session),
                Effect::Copy { text } => self.actions.push(Action::Bytes(copy_to_clipboard(&text))),
                Effect::Bell => self.bell(),
                Effect::Quit => self.quit(Exit::Ok),
            }
        }
    }

    /// Ctrl-O: the saved sessions are read for the list, unless something is out or the read already is.
    fn list(&mut self) {
        match self.current {
            Some(current) if !self.busy() && !self.listing => {
                self.actions.push(Action::List {
                    current,
                    sent: self.sent,
                });
                self.listing = true;
            }
            Some(_) | None => self.bell(),
        }
    }

    /// Enter on a card of the list: its session is opened in place of this one; with something out, the bell.
    fn resume(&mut self, card: CardId) {
        let chosen = usize::try_from(card.0)
            .ok()
            .and_then(|place| self.listed.get(place).copied());
        match chosen {
            Some(session) if !self.busy() => {
                self.actions.push(Action::Open { session });
                self.opening = true;
            }
            Some(_) | None => self.bell(),
        }
    }

    /// Starts a run: a prompt of `text` (the UI echoed it), or, `None`, the active path's last request sent again
    /// (the UI is told a turn started, as nothing was echoed). Its requests go to the engine: it holds this session's.
    fn begin(&mut self, text: Option<String>) {
        self.sent = self.current;
        let cancel = CancellationToken::new();
        self.run = Some(Run {
            cancel: cancel.clone(),
            cancelled: false,
            started: false,
        });
        let action = if let Some(text) = text {
            Action::Prompt { text, cancel }
        } else {
            self.show(UiEvent::TurnStarted);
            Action::Resume { cancel }
        };
        self.actions.push(action);
    }

    /// The person asked to stop the turn on screen: a message that waits to start is dropped and its turn ends as
    /// stopped (it was never sent); else the run's token fires; else an edit or a retry whose move is out runs
    /// nothing when the move lands.
    fn interrupt(&mut self) {
        if self.next.take().is_some() {
            self.show(UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            });
        } else if self.run.is_some() {
            self.cancel();
        } else if matches!(self.moving, Some(Then::Send(_) | Then::Resume { .. })) {
            self.moving = Some(Then::Stand);
            self.show(UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            });
        }
    }

    /// Fires the running turn's token.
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
