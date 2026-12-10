//! What the chat has out, and the transitions of each part that need no screen.
//!
//! [`Out`] is one of three: the session is live, a session chosen in the list opens in its place, or the chat has
//! ended. While it is live, four lanes, each one enum, run beside each other ([`Lanes`]):
//!
//! - **[`Job`]**: what acts on the session, at most one at a time: a run, an edit that waits for the tree, a move, or
//!   none. Each variant owns what exists only while it is out: a run its token, its question and what was sent after
//!   its turn ended on screen; a move what follows it, the row it owes and what the session said it did. A run and a
//!   move hold the session ([`Job::holds`]); an edit that waits holds nothing.
//! - **[`Reads`]**: the tree read, off the loop's thread; one at a time, and one asked meanwhile follows it. A read
//!   never starts while a job holds the session (beside a run it is refused busy, beside a move it races it): it is
//!   owed to the job's end. One already out when a run starts may be refused busy, and is owed to the run's end.
//! - **[`List`]**: the saved sessions' read. It reads only other sessions, so it starts beside anything; it is shown
//!   when it lands only if no key came after the Ctrl-O that asked it (until it is on screen, keys are the composer's).
//! - **[`Pending`]**: a move or an opening the person asked while something was out that it must not start beside:
//!   one slot, checked against the state when the session is free. What the terminal sends after it waits with it.
//!
//! An opening has no lanes: it starts with all four idle, and what the terminal sends meanwhile waits in it. The end
//! has none either: nothing more is read or started.
//!
//! ```text
//!          submit, a queued message                         run_done
//!   Idle ─────────────────────────────▶ Run ──────────────────────────────▶ Idle (or Run: what waited)
//!    │ ▲  edit (a read is out)   ▲         interrupt: fire · quit: Leaving ─▶ Out::Ended once it returns
//!    │ └──────────── Edit ───────┘ read back: the edit's move    quit before it is taken ─▶ Out::Ended
//!    │ go, retry, edit (or the pending one, once free)  move_done
//!    ├──────────────────────────────────────────────▶ Move ───▶ Idle + the read that draws it (Stand), Run (Send, Resume)
//!    │ resume (or the pending one, once free)                     opened
//!    ├──────────────────────────────────────────────▶ Out::Open ─▶ Idle + the opened session's first read
//!    │ quit, a signal
//!    └──────────────────────────▶ Out::Ended
//! ```

use tokio::sync::oneshot;
use tongs_core::engine::CancellationToken;
use tongs_core::ids::SessionId;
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
    /// What the person asked that waits for the session to be free.
    pub(super) pending: Pending,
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

    /// Whether the job holds the session: a run or a move has its lock, so a tree read waits for it.
    pub(super) const fn holds(&self) -> bool {
        match self {
            Job::Run(_) | Job::Move(_) => true,
            Job::Idle | Job::Edit(_) => false,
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
}

impl Run {
    /// A run that its token `cancel` stops, asked of the runtime and not yet taken.
    pub(super) const fn new(cancel: CancellationToken) -> Self {
        Self {
            start: Start::Asked,
            cancel: Cancel::Armed(cancel),
            question: Question::Closed,
            shows: Shows::Run,
        }
    }
}

/// How far a run got: asked of the runtime, spawned by it, or started by the core (`RunStarted`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Start {
    /// Asked, and the runtime has not taken the action yet: nothing runs, so a quit withdraws it and ends the chat.
    Asked,
    /// Spawned, and the core has not said it started: a run that ends now was refused before it began, and sent no
    /// event of its end.
    Spawned,
    /// It did: its events say how it ends.
    Started,
}

impl Start {
    /// The runtime took the run's action: it is spawned (a run the core started stays started).
    #[must_use]
    pub(super) const fn taken(self) -> Self {
        match self {
            Start::Asked | Start::Spawned => Start::Spawned,
            Start::Started => Start::Started,
        }
    }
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
    /// None is out or owed.
    #[default]
    Idle,
    /// One is out; `then` is asked when it comes back.
    Out {
        /// What it was asked for.
        request: Request,
        /// One asked meanwhile.
        then: Option<Request>,
    },
    /// One is asked while a job holds the session: it starts when the job ends.
    Owed(Request),
}

impl Reads {
    /// Where what the terminal sends waits while a read draws a move; `None` when none does.
    pub(super) fn waiting(&mut self) -> Option<&mut Waiting> {
        match self {
            Reads::Out { request, then } => match request.waiting() {
                Some(waiting) => Some(waiting),
                None => then.as_mut().and_then(Request::waiting),
            },
            Reads::Owed(request) => request.waiting(),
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

/// The saved sessions' read: until the list is on screen, keys are the composer's, so a key after Ctrl-O withdraws it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum List {
    /// None is out.
    #[default]
    Idle,
    /// It is out, and opens when it lands: no key came since Ctrl-O.
    Asked,
    /// It is out, and is dropped when it lands: a key came after Ctrl-O.
    Withdrawn,
}

impl List {
    /// A key came: a list not yet on screen is no longer wanted.
    #[must_use]
    pub(super) const fn key(self) -> Self {
        match self {
            List::Asked | List::Withdrawn => List::Withdrawn,
            List::Idle => List::Idle,
        }
    }
}

/// A move or an opening the person asked while something was out that it must not start beside (a tree read, a run
/// whose end is drawn and whose future has not returned): it goes once the session is free, checked against the
/// tree and the list as they are then. One slot: what the terminal sends after it waits with it, so the next thing
/// the person asks comes after it is drawn; a request put in the slot while one waits takes its place.
#[derive(Debug, Default)]
pub(super) enum Pending {
    /// Nothing waits.
    #[default]
    Nothing,
    /// `want` waits, and what the terminal sent since with it.
    Waits {
        /// What the person asked.
        want: Want,
        /// What the terminal sent since.
        waiting: Waiting,
    },
}

/// What a pending request asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Want {
    /// Enter on this node in the tree: go there.
    Go(NodeId),
    /// `r` on this node in the tree: retry its answer.
    Retry(NodeId),
    /// Enter on a card of the list: open its session in this one's place.
    Open(SessionId),
}

impl Pending {
    /// `want` waits: in the slot's place when it is empty, else in the place of the one waiting, and what the terminal
    /// sent while that one waited waits for this one, in order.
    #[must_use]
    pub(super) fn put(self, want: Want) -> Self {
        let waiting = match self {
            Pending::Nothing => Waiting::default(),
            Pending::Waits { waiting, .. } => waiting,
        };
        Pending::Waits { want, waiting }
    }

    /// Where what the terminal sends waits for it; `None` when nothing waits.
    pub(super) fn waiting(&mut self) -> Option<&mut Waiting> {
        match self {
            Pending::Waits { waiting, .. } => Some(waiting),
            Pending::Nothing => None,
        }
    }
}
