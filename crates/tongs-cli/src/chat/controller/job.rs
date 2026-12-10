//! What the chat has out, and the transitions of each part that need no screen.
//!
//! [`Out`] is one of three: the session is live, a session chosen in the list opens in its place, or the chat has
//! ended. While it is live, three lanes, each one enum, run beside each other ([`Lanes`]):
//!
//! - **[`Job`]**: what acts on the session, at most one at a time: a run, an edit that waits for the tree, a move, or
//!   none. Each variant owns what exists only while it is out: a run its token, its question and what was sent after
//!   its turn ended on screen; a move what follows it, the row it owes and what the session said it did.
//! - **[`Reads`]**: the tree read, off the loop's thread; one at a time, and one asked meanwhile follows it. It runs
//!   beside a run (a message sent while the tree after the last run is read starts at once; a read asked while the run
//!   is on waits for it, as one beside it is refused busy) and beside an edit, which waits for it.
//! - **[`List`]**: the saved sessions' read. A run, a move or a tree read may start while it is out; it opens only on a
//!   chat with nothing else out, else the bell rings.
//!
//! An opening has no lanes: it starts with all three idle, and what the terminal sends meanwhile waits in it. The end
//! has none either: nothing more is read or started.
//!
//! ```text
//!          submit, a queued message                         run_done
//!   Idle ─────────────────────────────▶ Run ──────────────────────────────▶ Idle (or Run: what waited)
//!    │ ▲  edit (a read is out)   ▲         interrupt: fire · quit: Leaving ─▶ Out::Ended once it returns
//!    │ └──────────── Edit ───────┘ read back: the edit's move
//!    │ go, retry, edit                      move_done
//!    ├──────────────────────────▶ Move ─────────────▶ Idle + the read that draws it (Stand), Run (Send, Resume)
//!    │ resume (all lanes idle)              opened
//!    ├──────────────────────────▶ Out::Open ────────▶ Idle + the opened session's first read
//!    │ quit, a signal
//!    └──────────────────────────▶ Out::Ended
//! ```

use tokio::sync::oneshot;
use tongs_core::engine::CancellationToken;
use tongs_core::tools::Decision;
use tongs_tui::{MoveKind, Msg, NodeId, Stop, Tokens};

use crate::chat::keys::Turn;
use crate::chat::tree::Moved;
use crate::exit::Exit;

/// What the chat has out.
#[derive(Debug)]
pub(super) enum Out {
    /// The session is open, and its lanes say what is out on it.
    Live(Box<Lanes>),
    /// A session chosen in the list opens in place of this one: nothing else is out, and what the terminal sends
    /// meanwhile waits for it.
    Open(Waiting),
    /// The chat ends with this exit: it was quit with no run on, or its run has ended since. Nothing more is read or
    /// started.
    Ended(Exit),
}

impl Default for Out {
    fn default() -> Self {
        Out::Live(Box::default())
    }
}

impl Out {
    /// Where the run is, for the key router.
    pub(super) fn turn(&self) -> Turn {
        match self {
            Out::Live(lanes) => lanes.job.turn(),
            Out::Open(_) | Out::Ended(_) => Turn::Idle,
        }
    }

    /// The exit the chat ends with, once it has ended.
    pub(super) const fn ending(&self) -> Option<Exit> {
        match self {
            Out::Ended(exit) => Some(*exit),
            Out::Live(_) | Out::Open(_) => None,
        }
    }
}

/// The lanes of a live session.
#[derive(Debug, Default)]
pub(super) struct Lanes {
    /// What acts on the session.
    pub(super) job: Job,
    /// The tree read.
    pub(super) reads: Reads,
    /// The saved sessions' read.
    pub(super) list: List,
}

/// What acts on the session.
#[derive(Debug, Default)]
pub(super) enum Job {
    /// Nothing: a message starts a run, Enter in the tree moves, Ctrl-O lists.
    #[default]
    Idle,
    /// A run is on.
    Run(Run),
    /// An edit waits for the tree read that is out: its branch point is read from the tree after it.
    Edit(Edit),
    /// A move is out (a switch, a branch, an edit's or a retry's branch).
    Move(Move),
}

impl Job {
    /// Where the run is, for the key router.
    const fn turn(&self) -> Turn {
        match self {
            Job::Run(run) => match run.cancel {
                Cancel::Armed(_) => Turn::Running,
                Cancel::Fired | Cancel::Leaving(_) => Turn::Cancelling,
            },
            Job::Idle | Job::Edit(_) | Job::Move(_) => Turn::Idle,
        }
    }
}

/// The run that is on.
#[derive(Debug)]
pub(super) struct Run {
    /// Whether the core said it started.
    pub(super) start: Start,
    /// Its token, or that it fired.
    pub(super) cancel: Cancel,
    /// The question it asked the person.
    pub(super) question: Question,
    /// Whose turn the UI shows: the run's own, or that of what the person sent after the run's turn ended on screen.
    pub(super) shows: Shows,
    /// A tree read asked while it runs (a read beside a run is refused busy): asked when it returns.
    pub(super) owed: Option<Request>,
}

impl Run {
    /// A run that its token `cancel` stops, spawned and not yet started.
    pub(super) const fn new(cancel: CancellationToken) -> Self {
        Self {
            start: Start::Spawned,
            cancel: Cancel::Armed(cancel),
            question: Question::Closed,
            shows: Shows::Run,
            owed: None,
        }
    }
}

/// Whether a run's core said it started (`RunStarted`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Start {
    /// Not yet: a run that ends now was refused before it began, and sent no event of its end.
    Spawned,
    /// It did: its events say how it ends.
    Started,
}

/// A run's token, until it fires.
#[derive(Debug)]
pub(super) enum Cancel {
    /// Not fired: the token that stops the run.
    Armed(CancellationToken),
    /// Fired: the person asked the run to stop. Its task drops it if it has not ended within its grace.
    Fired,
    /// Fired because the chat is to end with this exit once the run has returned.
    Leaving(Exit),
}

impl Cancel {
    /// The person asks the run to stop: the token fires, once. Only this and [`Cancel::leave`] leave `Armed`, so a
    /// run whose cancel is not `Armed` has had its token fired.
    #[must_use]
    pub(super) fn fire(self) -> Self {
        match self {
            Cancel::Armed(token) => {
                token.cancel();
                Cancel::Fired
            }
            stopped @ (Cancel::Fired | Cancel::Leaving(_)) => stopped,
        }
    }

    /// The chat is asked to end with `exit` once the run has returned: the token fires; the first exit asked stands.
    #[must_use]
    pub(super) fn leave(self, exit: Exit) -> Self {
        match self.fire() {
            Cancel::Armed(_) | Cancel::Fired => Cancel::Leaving(exit),
            leaving @ Cancel::Leaving(_) => leaving,
        }
    }

    /// How the run's turn ends on screen when its own events drew no end: stopped once its token fired.
    pub(super) const fn stop(&self) -> Stop {
        match self {
            Cancel::Armed(_) => Stop::Done,
            Cancel::Fired | Cancel::Leaving(_) => Stop::Cancelled,
        }
    }
}

/// The question a run asked of the person, joined from its two halves: the card (the core's `ApprovalRequested`
/// event) and the approver's reply, which come on different channels. The gate asks one call at a time.
#[derive(Debug)]
pub(super) enum Question {
    /// None is open.
    Closed,
    /// The approver's reply waits for the person's decision.
    Asked(oneshot::Sender<Decision>),
    /// The person decided before the approver's reply arrived: it is answered on arrival.
    Decided(Decision),
}

impl Question {
    /// The approver's reply has arrived: answered now if the person has decided. A reply still open is one the gate
    /// withdrew (it asks one call at a time): the newer takes its place.
    #[must_use]
    pub(super) fn ask(self, reply: oneshot::Sender<Decision>) -> Self {
        match self {
            Question::Decided(decision) => {
                answer(reply, decision);
                Question::Closed
            }
            Question::Closed | Question::Asked(_) => Question::Asked(reply),
        }
    }

    /// The person decided: the reply is answered, or the decision waits for it. The last decision stands.
    #[must_use]
    pub(super) fn decide(self, decision: Decision) -> Self {
        match self {
            Question::Asked(reply) => {
                answer(reply, decision);
                Question::Closed
            }
            Question::Closed | Question::Decided(_) => Question::Decided(decision),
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

/// Whose turn the UI shows while a run is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Shows {
    /// The run's own: its end ends the turn on screen.
    Run,
    /// A message sent after the run's turn ended on screen: it waits for the run to return, and the run's end draws
    /// nothing.
    Prompt(String),
    /// An edit of an earlier turn's message sent after the run's turn ended on screen (the UI drew its fork rule and the
    /// text): it waits for the run to return.
    Edit(Edit),
}

/// An edit of `node`'s prompt to `text`: a new head where the turn's messages began, and the text sent there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Edit {
    /// The node whose prompt was edited.
    pub(super) node: NodeId,
    /// The edited prompt.
    pub(super) text: String,
}

/// A move that is out.
#[derive(Debug)]
pub(super) struct Move {
    /// What follows it.
    pub(super) then: Then,
    /// The row it owes once it is done.
    pub(super) owed: Owed,
    /// What the session said it did (`Branched`, `HeadSwitched`); `None` until that event is read, or when it was lost.
    pub(super) moved: Option<Moved>,
}

/// What follows a move.
#[derive(Debug)]
pub(super) enum Then {
    /// The person stands at the new place: the tree read after the move draws it (the switch line, the path it went
    /// to). What the terminal sends meanwhile waits until it is drawn, so a message typed then is drawn below it.
    Stand(Waiting),
    /// An edit: the UI drew its fork rule and the text and runs its turn; the text is sent on the new head.
    Send(String),
    /// A retry: the fork rule from `from_turn` is drawn and the request sent again. What the terminal sends meanwhile
    /// waits for the retry's turn, so a message typed then is queued behind it.
    Resume {
        /// The turn the retried request ended in.
        from_turn: u32,
        /// What the terminal sent meanwhile.
        waiting: Waiting,
    },
}

/// The row a move owes: the move's word and the bound the screen quoted for it (`None`: it quoted none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Owed {
    /// The move's word.
    pub(super) what: MoveKind,
    /// The bound the screen quoted.
    pub(super) quoted: Option<Tokens>,
}

/// What the terminal sent while the screen waited for a job to draw: handed to the UI, in order, once it has.
#[derive(Debug, Default)]
pub(super) struct Waiting(Vec<Msg>);

impl Waiting {
    /// Keeps `message` for later.
    pub(super) fn push(&mut self, message: Msg) {
        self.0.push(message);
    }

    /// The messages kept, in order.
    pub(super) fn into_messages(self) -> Vec<Msg> {
        self.0
    }

    /// These messages, then `later`'s.
    #[must_use]
    fn and(mut self, later: Self) -> Self {
        self.0.extend(later.0);
        self
    }
}

/// The tree read's lane.
#[derive(Debug, Default)]
pub(super) enum Reads {
    /// None is out.
    #[default]
    Idle,
    /// One is out; `then` is asked when it comes back.
    Out {
        /// What it was asked for.
        request: Request,
        /// One asked meanwhile.
        then: Option<Request>,
    },
}

impl Reads {
    /// Where what the terminal sends waits while a read draws a move; `None` when none does.
    pub(super) fn waiting(&mut self) -> Option<&mut Waiting> {
        match self {
            Reads::Out { request, then } => match request.waiting() {
                Some(waiting) => Some(waiting),
                None => then.as_mut().and_then(Request::waiting),
            },
            Reads::Idle => None,
        }
    }
}

/// A tree read asked for.
#[derive(Debug, Default)]
pub(super) struct Request {
    /// The move it draws; `None` for a plain read (after a run, a session's first).
    pub(super) draws: Option<Draw>,
    /// Whether it shows the resume card.
    pub(super) card: bool,
}

impl Request {
    /// A read that draws nothing but, with `card`, the resume card.
    pub(super) const fn plain(card: bool) -> Self {
        Self { draws: None, card }
    }

    /// This request and `later` as one: the later move wins, what waited for either waits for both, a card asked by
    /// either stays.
    #[must_use]
    pub(super) fn merge(self, later: Self) -> Self {
        let draws = match (self.draws, later.draws) {
            (Some(earlier), Some(later)) => Some(Draw {
                moved: later.moved.or(earlier.moved),
                waiting: earlier.waiting.and(later.waiting),
            }),
            (Some(draw), None) | (None, Some(draw)) => Some(draw),
            (None, None) => None,
        };
        Self {
            draws,
            card: self.card || later.card,
        }
    }

    /// `earlier`, when there is one, merged with this later request.
    #[must_use]
    pub(super) fn after(self, earlier: Option<Self>) -> Self {
        match earlier {
            Some(earlier) => earlier.merge(self),
            None => self,
        }
    }

    /// Where what the terminal sends waits for this read; `None` when it draws no move.
    pub(super) fn waiting(&mut self) -> Option<&mut Waiting> {
        self.draws.as_mut().map(|draw| &mut draw.waiting)
    }
}

/// A move that stands somewhere, drawn from the tree read after it.
#[derive(Debug)]
pub(super) struct Draw {
    /// What the session said the move did; `None` when its event was lost (the tree is drawn, the path is not).
    pub(super) moved: Option<Moved>,
    /// What the terminal sent since the move started.
    pub(super) waiting: Waiting,
}

/// The saved sessions' read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum List {
    /// None is out.
    #[default]
    Idle,
    /// It is out.
    Out,
}
