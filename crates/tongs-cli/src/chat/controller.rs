//! The chat without its I/O: the UI, the frame pacer, the event mapping, and what is out ([`job::Out`]), with the
//! rules that join them. The runtime ([`super::runtime`]) feeds it what arrives (a key, a core event, a question from
//! the approver, a job's end, a signal) and carries out what it asks (start a prompt, write bytes, draw a frame);
//! everything that decides is here, where a test drives it without a terminal.
//!
//! - **What is out** is one value ([`job::Out`]): the live session's three lanes (the job that acts on it: a run, an
//!   edit waiting for the tree, a move, or none; the tree read; the list's read), a session opening in its place, or
//!   the chat's end once it is quit with no run on. Every change is one of the transitions below, matched on those
//!   enums with every variant named.
//! - **Keys** go to the UI, which owns the composer, the prompt's three answers, the queue and the stop; the chat
//!   keeps two of its own ([`super::keys::route`]): `r` in the tree, and a second Ctrl-C while a cancel lands. While a
//!   session opens or a move is drawn, what the terminal sends waits for it and is handed to the UI after.
//! - **A question** is shown by the core's `ApprovalRequested` event and answered through the approver's one-shot
//!   reply; the two arrive on different channels, so a decision made before the reply is there waits for it. The
//!   question is the run's: it goes with it.
//! - **One end a run.** The UI's turn is the run: each request's end is a `Usage`, and the run's end is the one
//!   `TurnEnded` (or a refusal row) its events send. The run's own end says so again, which draws nothing on a UI
//!   whose turn has ended; but once the person sent a message after the run's turn ended on screen (a queued one, or
//!   a new one), the UI runs that one's turn, and the run's end starts it instead. A refusal row the run outlives (an
//!   unreadable call, lost events) ends the UI's turn, so the turn is shown again after it: the run stays stoppable
//!   and a message sent meanwhile is queued, not sent beside it.
//! - **Quitting** fires the run's token and ends the chat only when the run has ended, so the journal is whole; with
//!   no run on (or one asked that the runtime has not taken, which is withdrawn), the chat ends at once and reads
//!   nothing more. A quit key is never held behind what waits: it is judged against the screen as it stands.
//! - **No key is lost to timing.** A move or an opening asked while something is out that it must not start beside
//!   (a tree read, a run whose end is drawn and whose future has not returned, an opening) waits in one slot and goes
//!   once nothing is out, checked against the tree and the list as they are then; what the terminal sends after it
//!   waits with it. The bell rings for a request wrong in itself (a turn running on screen, nowhere to go, nothing to
//!   retry), never for one that came a moment early.
//! - **Frames**: every message marks the screen dirty, and a frame is drawn at most once per [`FRAME_MS`]: a burst of
//!   deltas or keys costs one frame.
//! - **The tree** is read again after every run and after a move that stands somewhere (a refresh, off the loop's
//!   thread: prices are a walk of the whole journal); one read is out at a time, and one asked for meanwhile follows
//!   it; one asked while a run or a move holds the session is owed to its end, so a read never races a move for the
//!   session (an edit sent behind a run branches first, and the read follows the branch). A move (switch, branch)
//!   starts only with nothing out. An edit runs at once on the head its move made; a retry sends its request again
//!   there, and a switch or a branch waits for the read that draws it (the UI's switch line, then the path it went to
//!   past where it parts from the one on screen). What the terminal sends while a switch, a branch or a retry is out
//!   waits until it is drawn, so a message typed meanwhile is drawn below it.
//! - **Other sessions** (Ctrl-O): the list is read at once, beside whatever is out (it reads only other sessions),
//!   and opens when it lands unless a key came after the Ctrl-O: until the list is on screen the keys are the
//!   composer's. Enter opens the chosen session in place of this one once nothing is out (its header, transcript and
//!   resume card, as `--session` draws them), and a refusal leaves this one as it was. What the terminal sends while
//!   it opens waits for it, so a message typed meanwhile follows the opened transcript and goes to the opened
//!   session. The chat remembers whose request it sent the engine last: once that is another session's, the open
//!   session's floors are gone ([`super::tree::elsewhere`]).
//! - **The clock**: the UI's instants are the runtime's plus a shift that grows by each replayed transcript's span, so
//!   a transcript played into the live UI keeps its own durations and the clock never goes back.
//! - **What a move cost**: a move that is done (a switch, a branch, an edit, a retry) or a session opened again with
//!   its resume card owes one row: the next request's re-read from its own counts, beside the bound the screen quoted
//!   for the move (the switch line's, the resume card's; none for a fork rule). The next request's end pays it, with
//!   counts or without.

mod job;

use std::mem;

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

use self::job::{
    Cancel, Draw, Edit, Job, Lanes, List, Move, Out, Owed, Pending, Question, Reads, Request, Run,
    Shows, Start, Then, Waiting, Want,
};
use super::approver::Ask;
use super::keys::{self, Facts, Route};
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

impl Action {
    /// Whether this starts a run.
    const fn runs(&self) -> bool {
        match self {
            Action::Prompt { .. } | Action::Resume { .. } => true,
            Action::Branch { .. }
            | Action::Switch { .. }
            | Action::Refresh { .. }
            | Action::List { .. }
            | Action::Open { .. }
            | Action::Bytes(_) => false,
        }
    }
}

/// How a run's task ended.
#[derive(Debug)]
pub(crate) enum Finish {
    /// Its future returned, with every event it sent read before this.
    Returned(Result<RunEnd, RunError>),
    /// It had not ended its grace after its token fired, and its future was dropped (the next open repairs the
    /// journal).
    Dropped,
}

/// How a run begins.
enum Begin {
    /// A prompt of this text, which the UI echoed.
    Message(String),
    /// The active path's last request, sent again (a retry): the UI is told a turn started, as nothing was echoed.
    Again,
}

/// What becomes of an edit that waited for a tree read once it lands.
#[derive(Clone, Copy)]
enum Edits {
    /// It goes on: its branch starts, or it waits again for a read asked again.
    Go,
    /// The read failed and its refusal row ended the edit's turn on screen: it is dropped, unsent.
    Drop,
}

/// Where what the terminal sends goes now.
enum Inbox<'a> {
    /// To the key router and the UI.
    Now,
    /// It waits for a job to draw.
    Waits(&'a mut Waiting),
    /// Nowhere: the chat has ended.
    Shut,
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

/// What belongs to the session open now: made whole when one opens, so nothing of the one it replaces stays.
#[derive(Debug)]
struct Here {
    /// What the session's events become on screen.
    mapper: Mapper,
    /// The tree the overlay shows, and what its nodes do.
    shown: Shown,
    /// The tip of the path on screen, as the last refresh read it: where a move starts from.
    tip: Option<EntryId>,
    /// The row a done move owes: the next request's end draws it.
    paying: Option<Owed>,
    /// The session of each card of the last list, by card id.
    listed: Vec<SessionId>,
}

impl Here {
    /// A session nothing of which is on screen yet; folders on its approval cards are written under `home` as `~`.
    fn new(home: Option<String>) -> Self {
        Self {
            mapper: Mapper::new(home),
            shown: Shown::default(),
            tip: None,
            paying: None,
            listed: Vec::new(),
        }
    }
}

/// The chat's state and rules.
#[derive(Debug)]
pub(crate) struct Controller {
    ui: Ui,
    pacer: Pacer,
    /// What belongs to the session open now.
    here: Here,
    /// What is out: the live session's lanes, an opening, or the chat's end.
    out: Out,
    /// What the runtime must do.
    actions: Vec<Action>,
    /// The UI events of the event being mapped; kept to reuse its room.
    scratch: Vec<UiEvent>,
    /// Added to the runtime's instants (see the module's docs).
    shift: u64,
    /// The runtime's last instant.
    last: Mono,
    /// The header the chat opened with, drawn again above a session opened from the list.
    header: Option<UiEvent>,
    /// The person's home folder, which folders on approval cards are written under as `~`.
    home: Option<String>,
    /// The session open now.
    current: Option<SessionId>,
    /// The session whose request the chat sent the engine last: the engine holds no other session's floor.
    sent: Option<SessionId>,
}

impl Controller {
    /// A chat on a terminal of `config`'s size that has shown nothing yet.
    pub(crate) fn new(config: Config) -> Self {
        Self {
            ui: Ui::new(config),
            pacer: Pacer::new(FRAME_MS),
            here: Here::new(None),
            out: Out::default(),
            actions: Vec::new(),
            scratch: Vec::new(),
            shift: 0,
            last: Mono(0),
            header: None,
            home: None,
            current: None,
            sent: None,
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
        self.here = Here::new(self.home.clone());
        if let Some(header) = self.header.clone() {
            self.show(header);
        }
        self.play(replay, at);
        self.refresh(Request::plain(resumed));
    }

    /// Plays a transcript into the UI at `at` (an instant of the runtime's): its rows become scrollback, the sends and
    /// bells its replay makes are not acted on (no run is on while one plays, and what the terminal sent meanwhile
    /// waits, so the UI holds no queued message to send), and the clock moves on by its span.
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
            turn: self.out.turn(),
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

    /// Where what the terminal sends goes now: it waits while a session opens, while a switch, a branch or a retry is
    /// out, while the read that draws a switch or a branch is, and while a move or an opening the person asked waits
    /// to start; after the chat's end it goes nowhere.
    fn inbox(&mut self) -> Inbox<'_> {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            Out::Open(waiting) => return Inbox::Waits(waiting),
            Out::Ended(_) => return Inbox::Shut,
        };
        let Lanes {
            job,
            reads,
            list: _,
            pending,
        } = &mut **lanes;
        let waiting = match job {
            Job::Move(Move {
                then: Then::Stand(waiting) | Then::Resume { waiting, .. },
                ..
            }) => Some(waiting),
            Job::Idle
            | Job::Run(_)
            | Job::Edit(_)
            | Job::Move(Move {
                then: Then::Send(_),
                ..
            }) => match reads.waiting() {
                Some(waiting) => Some(waiting),
                None => pending.waiting(),
            },
        };
        match waiting {
            Some(waiting) => Inbox::Waits(waiting),
            None => Inbox::Now,
        }
    }

    /// A message from the terminal: a key, a paste, a resize or a focus change. A quit is never held behind what
    /// waits: it is judged against the screen as it stands (which shows none of what waits) and ends the chat as a
    /// signal does. A key or a paste withdraws a list not yet on screen: until it is, keys are the composer's.
    pub(crate) fn input(&mut self, message: Msg) {
        let quits = self.quits(&message);
        match (self.inbox(), quits) {
            (Inbox::Now, false | true) => {}
            (Inbox::Waits(waiting), false) => {
                waiting.push(message);
                return;
            }
            (Inbox::Waits(_), true) => {
                self.quit(Exit::Ok);
                self.pacer.mark_dirty();
                return;
            }
            (Inbox::Shut, false | true) => return,
        }
        let route = match &message {
            Msg::Key(key) => {
                self.withdraw_list();
                keys::route(*key, self.facts())
            }
            Msg::Paste { .. } => {
                self.withdraw_list();
                Route::Ui
            }
            Msg::Event(_) | Msg::Resize { .. } | Msg::Tick { .. } | Msg::Focus { .. } => Route::Ui,
        };
        match route {
            Route::Ui => {
                let effects = self.ui.apply(message);
                self.effects(effects);
            }
            Route::Retry(node) => {
                // The tree is open (the route read its selection): Esc closes it and decides nothing.
                drop(self.ui.apply(Msg::Key(Key::plain(KeyCode::Esc))));
                self.ask_for(Want::Retry(node));
            }
            Route::Quit => self.quit(Exit::Ok),
        }
        self.pacer.mark_dirty();
    }

    /// Whether `message` ends the chat as it comes: a second Ctrl-C while a cancel lands, or a key the UI quits on as
    /// the screen stands (Ctrl-D, or Ctrl-C, on the empty composer it shows).
    fn quits(&self, message: &Msg) -> bool {
        match message {
            Msg::Key(key) => {
                keys::route(*key, self.facts()) == Route::Quit || self.ui.state().quits(*key)
            }
            Msg::Event(_)
            | Msg::Paste { .. }
            | Msg::Resize { .. }
            | Msg::Tick { .. }
            | Msg::Focus { .. } => false,
        }
    }

    /// A key came: a list asked for and not yet on screen is not shown when it lands.
    fn withdraw_list(&mut self) {
        match &mut self.out {
            Out::Live(lanes) => lanes.list = lanes.list.key(),
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    /// Hands what the terminal sent while a job drew to the UI, in order, as if it came now.
    fn release(&mut self, waiting: Waiting) {
        for message in waiting.into_messages() {
            self.input(message);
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
        if let (Event::RunStarted { .. }, Out::Live(lanes)) = (event, &mut self.out)
            && let Job::Run(run) = &mut lanes.job
        {
            run.start = Start::Started;
        }
        // The core sends a move's event only between runs, from the move's job; with no move out it has nothing to
        // tell.
        let held = self.held();
        if let (Some(moved), Out::Live(lanes)) = (Moved::of(event, self.here.tip), &mut self.out)
            && let Job::Move(out) = &mut lanes.job
        {
            out.moved = Some(match moved {
                Moved::Branched { price, from } if !held => Moved::Branched {
                    price: elsewhere(price),
                    from,
                },
                moved @ (Moved::Branched { .. } | Moved::Switched { .. }) => moved,
            });
        }
        // The first request's end after a move pays its row, from that request's own counts or with none. Lost events
        // may have held that end: a later request never stands in for it.
        if matches!(event, Event::Lagged { .. }) {
            self.here.paying = None;
        }
        let read = if let Event::TurnEnded { usage, .. } = event {
            self.here
                .paying
                .take()
                .and_then(|owed| move_read_event(owed.what, owed.quoted, usage))
        } else {
            None
        };
        let mut mapped = mem::take(&mut self.scratch);
        self.here.mapper.map(event, now, &mut mapped);
        mapped.extend(read);
        // A refusal row ends the UI's turn, but an unreadable call or lost events do not end the core's run: it asks
        // the model again. The turn goes on on screen too, so Esc still stops it and Enter still queues.
        let ends_run = matches!(event, Event::RunEnded { .. } | Event::RunFailed { .. });
        let refused = mapped
            .iter()
            .any(|ui_event| matches!(ui_event, UiEvent::Refusal { .. }));
        let survives = match &self.out {
            Out::Live(lanes) => match lanes.job {
                Job::Run(_) => refused && !ends_run,
                Job::Idle | Job::Edit(_) | Job::Move(_) => false,
            },
            Out::Open(_) | Out::Ended(_) => false,
        };
        for ui_event in mapped.drain(..) {
            self.show(ui_event);
        }
        if survives {
            self.show(UiEvent::TurnStarted);
        }
        self.scratch = mapped;
        self.pacer.mark_dirty();
    }

    /// The approver's question has arrived: answered now if the person already has. With no run on, the gate that
    /// asked is gone with it, and the reply is dropped unanswered.
    pub(crate) fn ask(&mut self, ask: Ask) {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => {
                    run.question = mem::replace(&mut run.question, Question::Closed).ask(ask.reply);
                }
                Job::Idle | Job::Edit(_) | Job::Move(_) => drop(ask),
            },
            Out::Open(_) | Out::Ended(_) => drop(ask),
        }
    }

    /// The person decided the open question. With no run on there is no gate to answer: its card went with its turn.
    fn decide(&mut self, decision: Decision) {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => {
                    run.question =
                        mem::replace(&mut run.question, Question::Closed).decide(decision);
                }
                Job::Idle | Job::Edit(_) | Job::Move(_) => {}
            },
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    /// The run is over and every event it sent has been read: its future returned, or it was dropped at the end of
    /// its grace. The UI's turn ends, or what the person sent after it starts; the tree is read again once nothing
    /// holds the session (after the edit's branch, or the next message's run), and then what waited for it goes.
    pub(crate) fn run_done(&mut self, finish: Finish) {
        let Run {
            start,
            cancel,
            question: _,
            shows,
        } = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Run(run) => run,
                job @ (Job::Idle | Job::Edit(_) | Job::Move(_)) => {
                    // The runtime reports a run's end only for the run it started, and the job leaves `Run` only
                    // here.
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        let stop = cancel.stop();
        // A quit waited for this end: the chat ends now, and what the rows below ask starts nothing.
        let leaving = match cancel {
            Cancel::Leaving(exit) => {
                self.out = Out::Ended(exit);
                true
            }
            Cancel::Armed(_) | Cancel::Fired => false,
        };
        match (finish, start) {
            // Refused before the run began (busy, a journal that cannot be read): no event says so. (The runtime
            // reports the end of a run it took, so one still asked is one it spawned.)
            (Finish::Returned(Err(error)), Start::Asked | Start::Spawned) => {
                self.show(refusal_of(&Refusal::of(&error)));
            }
            (Finish::Returned(Ok(_)), Start::Asked | Start::Spawned | Start::Started)
            | (Finish::Returned(Err(_)), Start::Started) => {}
            (Finish::Dropped, Start::Asked | Start::Spawned | Start::Started) => {
                self.show(UiEvent::Refusal {
                    reason: "dropped: the run did not end after its cancel and was dropped"
                        .to_owned(),
                    next_step: "the session's next message repairs its journal first".to_owned(),
                });
            }
        }
        match (leaving, shows) {
            // The run's end: a UI whose turn its events ended already draws nothing.
            (true | false, Shows::Run) => self.show(UiEvent::TurnEnded { stop }),
            // The UI shows the next one's turn; the chat ends before it is sent.
            (true, Shows::Prompt(_) | Shows::Edit(_)) => {}
            (false, Shows::Prompt(text)) => self.begin(Begin::Message(text)),
            (false, Shows::Edit(edit)) => self.edit(edit),
        }
        self.refresh(Request::plain(false));
        self.settle();
        self.pacer.mark_dirty();
    }

    /// The move is over: its `head` entry is synced (`Ok`), or it was refused and nothing was written.
    pub(crate) fn move_done(&mut self, result: Result<(), SessionError>) {
        let Move { then, owed, moved } = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Move(out) => out,
                job @ (Job::Idle | Job::Run(_) | Job::Edit(_)) => {
                    // The runtime reports a move's end only for the move it started, and the job leaves `Move` only
                    // here.
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        match (result, then) {
            (Ok(()), Then::Stand(waiting)) => {
                self.here.paying = Some(owed);
                self.refresh(Request {
                    draws: Some(Draw { moved, waiting }),
                    card: false,
                });
            }
            (Ok(()), Then::Send(text)) => {
                self.here.paying = Some(owed);
                self.begin(Begin::Message(text));
            }
            (Ok(()), Then::Resume { from_turn, waiting }) => {
                self.here.paying = Some(owed);
                let kept_tokens = match &moved {
                    Some(Moved::Branched { price, .. }) => kept(price),
                    Some(Moved::Switched { .. }) | None => None,
                };
                self.show(UiEvent::Forked {
                    from_turn,
                    kept_tokens,
                });
                self.begin(Begin::Again);
                self.release(waiting);
            }
            // A refusal row, and the tree as it is back on screen: a breadcrumb that went ahead to an edit's branch
            // comes back, whether the edit is still to be sent or was stopped since. For an edit still to be sent the
            // row also ends the turn the UI showed for its text.
            (Err(error), then) => {
                self.show(UiEvent::TreeChanged {
                    tree: self.here.shown.snapshot.clone(),
                });
                self.show(refusal_of(&Refusal::of(&error)));
                match then {
                    Then::Send(_) => {}
                    Then::Stand(waiting) | Then::Resume { waiting, .. } => self.release(waiting),
                }
            }
        }
        self.settle();
        self.pacer.mark_dirty();
    }

    /// The tree is read again: the overlay takes the tree, and what the move does on screen is drawn, then what the
    /// terminal sent while it waited for that. A read refused busy is asked again (once whatever holds the session
    /// ends); an edit that waited for the read goes on, unless the read failed otherwise: the refusal row ended the
    /// edit's turn on screen, and the edit goes with it, unsent. Then what waited for the session to be free goes.
    pub(crate) fn refreshed(&mut self, result: Result<Refreshed, SessionError>) {
        let (request, then) = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.reads) {
                Reads::Out { request, then } => (request, then),
                // The runtime reports a read's end only for the read it started, and the lane leaves `Out` only here.
                reads @ (Reads::Idle | Reads::Owed(_)) => {
                    lanes.reads = reads;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        let (then, waiting, edits) = match result {
            Ok(refreshed) => {
                self.take_tree(refreshed);
                (then, request.draws.map(|draw| draw.waiting), Edits::Go)
            }
            Err(SessionError::Busy { .. }) => {
                let again = match then {
                    Some(then) => request.merge(then),
                    None => request,
                };
                (Some(again), None, Edits::Go)
            }
            Err(error) => {
                self.show(refusal_of(&Refusal::of(&error)));
                (then, request.draws.map(|draw| draw.waiting), Edits::Drop)
            }
        };
        if let Some(then) = then {
            self.refresh(then);
        }
        // An edit that waited for the read goes on: it waits again if the read was asked again, else its move starts.
        let edit = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Edit(edit) => Some(edit),
                job @ (Job::Idle | Job::Run(_) | Job::Move(_)) => {
                    lanes.job = job;
                    None
                }
            },
            Out::Open(_) | Out::Ended(_) => None,
        };
        match (edit, edits) {
            (Some(edit), Edits::Go) => self.edit(edit),
            (Some(_), Edits::Drop) | (None, Edits::Go | Edits::Drop) => {}
        }
        if let Some(waiting) = waiting {
            self.release(waiting);
        }
        self.settle();
        self.pacer.mark_dirty();
    }

    /// The saved sessions are read: the list opens with them when no key came since the Ctrl-O that asked it (a
    /// journal that could not be read is counted on a row); after one, the composer had the keys, and the list, or
    /// why it could not be read, is not shown.
    pub(crate) fn listed(&mut self, result: Result<Listing, SessionError>) {
        let list = match &mut self.out {
            Out::Live(lanes) => mem::take(&mut lanes.list),
            // An opening starts with the list's lane idle, and the end reads nothing.
            Out::Open(_) | Out::Ended(_) => return,
        };
        match (list, result) {
            // The runtime reports the list's read only for the read it started, and the lane leaves `Asked` and
            // `Withdrawn` only here.
            (List::Idle | List::Withdrawn, Ok(_) | Err(_)) => {}
            (List::Asked, Ok(listing)) => {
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
                self.here.listed = listing.ids;
                self.show(UiEvent::SessionsListed {
                    sessions: listing.cards,
                });
            }
            (List::Asked, Err(error)) => self.show(refusal_of(&Refusal::of(&error))),
        }
        self.pacer.mark_dirty();
    }

    /// The session chosen in the list is open (`Ok`: its id and transcript; the runtime holds it now), or it was
    /// refused and the one open stays as it was. What belonged to the session left goes: its tree, the row its last
    /// move owed. Then what the terminal sent while it opened.
    pub(crate) fn opened(&mut self, result: Result<(SessionId, Replay), SessionError>) {
        // Taken, an opening leaves the lanes idle: the session (this one, or the opened one) has nothing out.
        let waiting = match mem::take(&mut self.out) {
            Out::Open(waiting) => waiting,
            out @ (Out::Live(_) | Out::Ended(_)) => {
                // The runtime reports an opening only for the one it started, and the chat leaves `Open` only here.
                self.out = out;
                return;
            }
        };
        match result {
            Ok((session, replay)) => self.enter(session, replay, true, self.last),
            Err(error) => self.show(refusal_of(&Refusal::of(&error))),
        }
        self.release(waiting);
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
                self.here.paying = Some(Owed {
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
        self.here.shown = refreshed.shown;
        self.here.tip = refreshed.tip;
    }

    /// Whether a move or an opening may start: no job is out and no tree read is out or owed.
    fn free(&self) -> bool {
        match &self.out {
            Out::Live(lanes) => match (&lanes.job, &lanes.reads) {
                (Job::Idle, Reads::Idle) => true,
                (Job::Idle, Reads::Out { .. } | Reads::Owed(_))
                | (
                    Job::Run(_) | Job::Edit(_) | Job::Move(_),
                    Reads::Idle | Reads::Out { .. } | Reads::Owed(_),
                ) => false,
            },
            Out::Open(_) | Out::Ended(_) => false,
        }
    }

    /// Whether the engine may still hold what the open session's journal says: the chat sent it no other session's
    /// request.
    fn held(&self) -> bool {
        self.sent.is_none() || self.sent == self.current
    }

    /// Asks for a tree read: after the read that is out, or owed until no job holds the session (a read beside a run
    /// is refused busy, one beside a move races it), which is now when none does. A read asked earlier and not yet
    /// sent goes with it.
    fn refresh(&mut self, request: Request) {
        match &mut self.out {
            Out::Live(lanes) => {
                lanes.reads = match mem::take(&mut lanes.reads) {
                    Reads::Out { request: out, then } => Reads::Out {
                        request: out,
                        then: Some(request.after(then)),
                    },
                    Reads::Owed(owed) => Reads::Owed(request.after(Some(owed))),
                    Reads::Idle => Reads::Owed(request),
                };
            }
            // An opening asks its session's first read once it lands, and the end reads nothing.
            Out::Open(_) | Out::Ended(_) => {}
        }
        self.start_owed();
    }

    /// Starts the owed tree read once no job holds the session.
    fn start_owed(&mut self) {
        let held = self.held();
        match &mut self.out {
            Out::Live(lanes) => match (lanes.job.holds(), mem::take(&mut lanes.reads)) {
                (false, Reads::Owed(request)) => {
                    self.actions.push(Action::Refresh {
                        moved: request.draws.as_ref().and_then(|draw| draw.moved.clone()),
                        card: request.card,
                        held,
                    });
                    lanes.reads = Reads::Out {
                        request,
                        then: None,
                    };
                }
                (true, reads) | (false, reads @ (Reads::Idle | Reads::Out { .. })) => {
                    lanes.reads = reads;
                }
            },
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    /// What a job's or a read's end lets go: the owed read once no job holds the session, then, once nothing is out,
    /// the move or the opening that waited for it.
    fn settle(&mut self) {
        self.start_owed();
        if !self.free() {
            return;
        }
        let pending = match &mut self.out {
            Out::Live(lanes) => mem::take(&mut lanes.pending),
            Out::Open(_) | Out::Ended(_) => return,
        };
        match pending {
            Pending::Nothing => {}
            Pending::Waits { want, waiting } => self.start(want, waiting),
        }
    }

    /// A move or an opening the person asked: with a turn running on screen, the bell (the screen says what holds the
    /// session); with nothing out, it starts; else it waits in the one slot until nothing is, and what the terminal
    /// sends meanwhile waits with it.
    fn ask_for(&mut self, want: Want) {
        if self.ui.state().is_running() {
            self.bell();
            return;
        }
        if self.free() {
            self.start(want, Waiting::default());
            return;
        }
        match &mut self.out {
            Out::Live(lanes) => lanes.pending = mem::take(&mut lanes.pending).put(want),
            // What the terminal sends waits while a session opens, and goes nowhere after the end.
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    /// Starts what the person asked, with nothing out, checked against the tree and the list as they are now: the bell
    /// where it is wrong in itself (nowhere to go, nothing to retry); then what the terminal sent since it was asked
    /// waits for the move to be drawn, or is handed on at once when nothing starts.
    fn start(&mut self, want: Want, waiting: Waiting) {
        match want {
            Want::Go(node) => self.go_now(node, waiting),
            Want::Retry(node) => self.retry_now(node, waiting),
            Want::Open(session) => match &mut self.out {
                Out::Live(_) => {
                    self.actions.push(Action::Open { session });
                    self.out = Out::Open(waiting);
                }
                Out::Open(_) | Out::Ended(_) => {}
            },
        }
    }

    /// Starts a move from no job: the runtime is asked for it, and the job remembers what follows it and the row it
    /// owes.
    fn start_move(&mut self, action: Action, then: Then, owed: Owed) {
        match &mut self.out {
            Out::Live(lanes) => {
                self.actions.push(action);
                lanes.job = Job::Move(Move {
                    then,
                    owed,
                    moved: None,
                });
            }
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    /// Rings the bell: a key the chat cannot act on now.
    fn bell(&mut self) {
        self.actions.push(Action::Bytes(b"\x07".to_vec()));
    }

    /// Enter on `node` in the tree, with nothing out: go there.
    fn go_now(&mut self, node: NodeId, waiting: Waiting) {
        if node == self.here.shown.snapshot.active {
            // The node the conversation is at: there is nowhere to go.
            self.release(waiting);
            return;
        }
        let target = self
            .here
            .shown
            .choices
            .get(&node)
            .map(|choice| choice.target.clone());
        let quoted = self.quoted(node);
        match (target, self.here.shown.unused.clone()) {
            (Some(Target::Switch(head)), _) => {
                let owed = Owed {
                    what: MoveKind::Switch,
                    quoted,
                };
                self.start_move(Action::Switch { head }, Then::Stand(waiting), owed);
            }
            (Some(Target::Branch(at)), Some(name)) => {
                let owed = Owed {
                    what: MoveKind::Branch,
                    quoted,
                };
                self.start_move(Action::Branch { at, name }, Then::Stand(waiting), owed);
            }
            (Some(Target::Branch(_)), None) | (None, Some(_) | None) => {
                self.bell();
                self.release(waiting);
            }
        }
    }

    /// The bound the switch line will quote for a move to `node`: its price in the tree on screen, which the UI's line
    /// reads too. `None` where no line is drawn (a node one step past where the conversation is) or it quotes none.
    fn quoted(&self, node: NodeId) -> Option<Tokens> {
        let tree = &self.here.shown.snapshot;
        tree.nodes
            .iter()
            .find(|candidate| candidate.id == node)
            .filter(|to| to.parent != Some(tree.active))
            .and_then(|to| to.price.reread)
    }

    /// The person sent `text`: the UI echoed it and shows its turn running. It starts a run, or waits for the run
    /// that is on. The UI sends only with no turn of its own running, so a turn the chat owed a waiting edit is over
    /// on screen, and the message takes its place.
    fn submit(&mut self, text: String) {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => run.shows = Shows::Prompt(text),
                Job::Idle | Job::Edit(_) => self.begin(Begin::Message(text)),
                Job::Move(_) => self.not_sent(),
            },
            Out::Open(_) => self.not_sent(),
            // The chat has ended: nothing more starts.
            Out::Ended(_) => {}
        }
    }

    /// An edit of `node`'s prompt to `edit.text`: a new head where the turn's messages began, and the text sent there.
    /// The UI drew the fork rule and the text and shows the turn running; with a run on, or a tree read out, it waits
    /// for it; with nowhere to branch the turn ends with a refusal row.
    fn edit(&mut self, edit: Edit) {
        match &mut self.out {
            Out::Live(lanes) => match (&mut lanes.job, &lanes.reads) {
                (Job::Run(run), Reads::Idle | Reads::Out { .. } | Reads::Owed(_)) => {
                    run.shows = Shows::Edit(edit);
                }
                (Job::Idle | Job::Edit(_), Reads::Out { .. }) => lanes.job = Job::Edit(edit),
                // A waiting edit the person replaced, or one whose read came back, or one sent behind a run whose read
                // is owed: this one goes now, and an owed read follows its branch.
                (Job::Idle | Job::Edit(_), Reads::Idle | Reads::Owed(_)) => {
                    lanes.job = Job::Idle;
                    self.branch_for(edit);
                }
                (Job::Move(_), Reads::Idle | Reads::Out { .. } | Reads::Owed(_)) => self.not_sent(),
            },
            Out::Open(_) => self.not_sent(),
            // The chat has ended: nothing more starts.
            Out::Ended(_) => {}
        }
    }

    /// Starts an edit's move with nothing out, or refuses it where the turn cannot be branched.
    fn branch_for(&mut self, edit: Edit) {
        let at = self
            .here
            .shown
            .choices
            .get(&edit.node)
            .and_then(|choice| choice.edit);
        match (at, self.here.shown.unused.clone()) {
            (Some(at), Some(name)) => {
                let owed = Owed {
                    what: MoveKind::Branch,
                    quoted: None,
                };
                self.start_move(Action::Branch { at, name }, Then::Send(edit.text), owed);
            }
            (None, _) | (_, None) => self.show(UiEvent::Refusal {
                reason: "no_branch: the turn cannot be branched before its message".to_owned(),
                next_step: "send the text as a new message".to_owned(),
            }),
        }
    }

    /// A message the UI started a turn for while a move or an opening is out: what the terminal sends then waits for
    /// it, so only a turn ended by something else gets here. The turn ends with a row that says it was not sent.
    fn not_sent(&mut self) {
        self.show(UiEvent::Refusal {
            reason: "not_sent: the message came while a move or an opening was out".to_owned(),
            next_step: "send it again".to_owned(),
        });
    }

    /// `r` on `node` in the tree, with nothing out: retry its answer.
    fn retry_now(&mut self, node: NodeId, waiting: Waiting) {
        let retry = self
            .here
            .shown
            .choices
            .get(&node)
            .and_then(|choice| choice.retry);
        if let (Some((at, from_turn)), Some(name)) = (retry, self.here.shown.unused.clone()) {
            let owed = Owed {
                what: MoveKind::Retry,
                quoted: None,
            };
            self.start_move(
                Action::Branch { at, name },
                Then::Resume { from_turn, waiting },
                owed,
            );
        } else {
            // Not an answer, or no head name free: nothing to retry.
            self.bell();
            self.release(waiting);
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

    /// What the runtime must do, in order; each is returned once. A run asked is the runtime's from here on.
    pub(crate) fn actions(&mut self) -> Vec<Action> {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => run.start = run.start.taken(),
                Job::Idle | Job::Edit(_) | Job::Move(_) => {}
            },
            Out::Open(_) | Out::Ended(_) => {}
        }
        mem::take(&mut self.actions)
    }

    /// The exit the chat ends with, once it is asked to end and no run is on.
    pub(crate) const fn ending(&self) -> Option<Exit> {
        self.out.ending()
    }

    /// The last bytes: the frame of what changed since the last one, then the UI's own end (the cursor below the
    /// live region, the region cleared).
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        self.ui.finish()
    }

    /// Acts on what the UI asked for.
    fn effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Submit { text } => self.submit(text),
                Effect::Edit { node, text } => self.edit(Edit { node, text }),
                Effect::Interrupt => self.interrupt(),
                Effect::Decide { decision, .. } => self.decide(match decision {
                    UiDecision::AllowOnce => Decision::AllowOnce,
                    UiDecision::AllowAlways => Decision::AllowAlways,
                    UiDecision::Reject => Decision::RejectOnce {
                        why: REJECTED.to_owned(),
                    },
                }),
                Effect::SwitchTo { node } => self.ask_for(Want::Go(node)),
                Effect::ListSessions => self.list(),
                Effect::Resume { session } => self.resume(session),
                Effect::Copy { text } => self.actions.push(Action::Bytes(copy_to_clipboard(&text))),
                Effect::Bell => self.bell(),
                Effect::Quit => self.quit(Exit::Ok),
            }
        }
    }

    /// Ctrl-O: the saved sessions are read for the list, beside whatever is out (the read touches only other
    /// sessions); a read already out serves.
    fn list(&mut self) {
        let sent = self.sent;
        match (&mut self.out, self.current) {
            (Out::Live(lanes), Some(current)) => {
                match lanes.list {
                    List::Idle => self.actions.push(Action::List { current, sent }),
                    List::Asked | List::Withdrawn => {}
                }
                lanes.list = List::Asked;
            }
            // Free is live; the current session is known from `open` on.
            (Out::Live(_), None) | (Out::Open(_) | Out::Ended(_), Some(_) | None) => self.bell(),
        }
    }

    /// Enter on a card of the list: its session is opened in place of this one, once nothing is out.
    fn resume(&mut self, card: CardId) {
        let chosen = usize::try_from(card.0)
            .ok()
            .and_then(|place| self.here.listed.get(place).copied());
        match chosen {
            Some(session) => self.ask_for(Want::Open(session)),
            None => self.bell(),
        }
    }

    /// Starts a run from no job: a prompt of the text the UI echoed, or the active path's last request sent again
    /// (the UI is told a turn started, as nothing was echoed). Its requests go to the engine: it holds this session's.
    fn begin(&mut self, how: Begin) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            // The chat has ended or opens another session: nothing starts.
            Out::Open(_) | Out::Ended(_) => return,
        };
        let cancel = CancellationToken::new();
        lanes.job = Job::Run(Run::new(cancel.clone()));
        self.sent = self.current;
        let action = match how {
            Begin::Message(text) => Action::Prompt { text, cancel },
            Begin::Again => {
                self.show(UiEvent::TurnStarted);
                Action::Resume { cancel }
            }
        };
        self.actions.push(action);
    }

    /// The person asked to stop the turn on screen: a message that waits to start is dropped and its turn ends as
    /// stopped (it was never sent); else the run's token fires; else an edit whose move is out runs nothing when the
    /// move lands, which then stands where it went.
    fn interrupt(&mut self) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            Out::Open(_) | Out::Ended(_) => return,
        };
        let stopped = match mem::take(&mut lanes.job) {
            Job::Run(mut run) => {
                let stopped = match mem::replace(&mut run.shows, Shows::Run) {
                    Shows::Prompt(_) | Shows::Edit(_) => true,
                    Shows::Run => {
                        run.cancel = run.cancel.fire();
                        false
                    }
                };
                lanes.job = Job::Run(run);
                stopped
            }
            // The edit is dropped before its move starts: the job stays idle.
            Job::Edit(_) => true,
            Job::Move(Move { then, owed, moved }) => {
                let (then, stopped) = match then {
                    Then::Send(_) => (Then::Stand(Waiting::default()), true),
                    // What the terminal sends waits while these are out, so no stop reaches them.
                    then @ (Then::Stand(_) | Then::Resume { .. }) => (then, false),
                };
                lanes.job = Job::Move(Move { then, owed, moved });
                stopped
            }
            Job::Idle => false,
        };
        if stopped {
            self.show(UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            });
        }
    }

    /// Asks the chat to end with `exit` (the first reason given stands): with a run on, its token fires and the chat
    /// ends once it has returned; with a run asked that the runtime has not taken, the run is withdrawn and the chat
    /// ends at once, as with none.
    fn quit(&mut self, exit: Exit) {
        match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Run(mut run) => match run.start {
                    Start::Asked => {
                        self.actions.retain(|action| !action.runs());
                        self.out = Out::Ended(exit);
                    }
                    Start::Spawned | Start::Started => {
                        run.cancel = run.cancel.leave(exit);
                        lanes.job = Job::Run(run);
                    }
                },
                Job::Idle | Job::Edit(_) | Job::Move(_) => self.out = Out::Ended(exit),
            },
            Out::Open(_) => self.out = Out::Ended(exit),
            // The first reason given stands.
            Out::Ended(_) => {}
        }
    }
}

#[cfg(test)]
mod tests;
