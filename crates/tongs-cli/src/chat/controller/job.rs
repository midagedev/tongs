//! What the chat has out, and the transitions of each part that need no screen.
//!
//! [`Out`] is one of three: the session is live, a session chosen in the list opens in its place, or the chat has
//! ended. While it is live, four lanes, each one enum, run beside each other ([`Lanes`]):
//!
//! - **[`Job`]**: what acts on the session, at most one at a time: a run, a shell line, a connection to another engine,
//!   an edit that waits for the tree, a move, or none. Each variant owns what exists only while it is out: a run its
//!   token, its question and what was sent after its turn ended on screen (a message, an edit, a `/compact`, a `!` line,
//!   a `/model NAME`: [`Shows`]); a shell line and a connection their token (they ask no question and send no event: the
//!   UI's turn ends with their own end); a move what follows it, the row it owes, what the session said it did and the
//!   token that starts its grace when the chat is quit. A run, a shell line, a connection and a move hold the session
//!   ([`Job::holds`]); an edit that waits holds nothing.
//! - **[`Reads`]**: the tree read, off the loop's thread; one at a time, and one asked meanwhile follows it. A read
//!   never starts while a job holds the session (beside a run it is refused busy, beside a move it races it): it is
//!   owed to the job's end. One already out when a run starts may be refused busy, and is owed to the run's end.
//! - **[`List`]**: the saved sessions' read. It reads only other sessions, so it starts beside anything; it is shown
//!   when it lands only if no key that types came after the Ctrl-O that asked it (until it is on screen, the text is
//!   the composer's), and the keys that move in a list wait for it.
//! - **[`Hold`]**: what the terminal's input waits for, in one place: nothing, the move that is out being drawn, or a
//!   request the person asked that waits for the session to be free (bound, when its key was pressed, to what the
//!   screen showed: [`Want`]).
//!
//! An opening has no lanes: it starts with all four idle, and what the terminal sends meanwhile waits in it. The end
//! has none either: nothing more is read or started.
//!
//! ```text
//!          submit, a queued message                         run_done
//!   Idle ─────────────────────────────▶ Run ──────────────────────────────▶ Idle (or Run, Shell, Connect: what waited)
//!    │ │  a shell line (`!cmd`)                  shell_done
//!    │ └───────────────────────────────▶ Shell ─────────────────────────▶ Idle (the UI's turn ends with it)
//!    │ ▲  edit (a read is out)   ▲         interrupt: fire · quit: Leaving ─▶ Out::Ended once it returns
//!    │ └──────────── Edit ───────┘ read back: the edit's move    quit before it is taken ─▶ Out::Ended
//!    │ go, retry, edit (or the asked one, once free)    move_done
//!    ├──────────────────────────────────────────────▶ Move ───▶ Idle + the read that draws it (Stand), Run (Send, Resume)
//!    │                                                  │ quit ─▶ Leaving ─▶ Out::Ended at its end or its grace's
//!    │ resume (or the asked one, once free)                       opened
//!    ├──────────────────────────────────────────────▶ Out::Open ─▶ Idle + the opened session's first read
//!    │ quit, a signal
//!    └──────────────────────────▶ Out::Ended
//!
//!   Hold (made only from Nothing):
//!          Nothing ── a request asked while not free ──▶ Asked ── free: taken out, it starts ──▶ Nothing
//!          Nothing ── a switch, a branch or a retry starts ──▶ Drawn ── its read lands, its retry is sent ──▶ Nothing
//!          a move or an opening refused, or a request wrong at its turn: what was held given back as a draft
//! ```

use tokio::sync::oneshot;
use tongs_core::engine::CancellationToken;
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::run::{RunEnd, RunError, Stop as CoreStop};
use tongs_core::tools::Decision;
use tongs_tui::{
    Key, KeyCode, KeyUse, Mono, MoveKind, Msg, NodeId, State, Stop, Tokens, is_interrupt_key,
    key_use,
};

use crate::chat::keys::Turn;
use crate::chat::map::Running;
use crate::chat::tree::{Moved, Target};
use crate::exit::Exit;

use super::Finish;

/// What the chat has out.
#[derive(Debug)]
pub(super) enum Out {
    /// The session is open, and its lanes say what is out on it.
    Live(Box<Lanes>),
    /// A session chosen in the list opens in place of this one: nothing else is out, and what the terminal sends
    /// meanwhile waits for it.
    Open(Waiting),
    /// The chat ends with this exit: it was quit with nothing on that must end first, or that has ended since.
    /// Nothing more is read or started.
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

/// The lanes of a live session. They are the session's own: an opening replaces them whole, so nothing asked in one
/// session (a request bound to its tree) outlives it.
#[derive(Debug, Default)]
pub(super) struct Lanes {
    /// What acts on the session.
    pub(super) job: Job,
    /// The tree read.
    pub(super) reads: Reads,
    /// The saved sessions' read.
    pub(super) list: List,
    /// What the terminal's input waits for.
    pub(super) hold: Hold,
    /// Whether the permission mode on screen is owed to the session's journal.
    pub(super) mode: Recording,
}

/// Whether the permission mode the person switched to is in the session's journal yet. A switch is written at once
/// when nothing holds the session, else when the job that does ends ([`Then::Recorded`]); a chat that is quit while one
/// is owed writes it before it ends, behind the grace a move has, and says so by name where it cannot (a tree read is
/// out, which has no grace to wait behind: `Controller::leave`); a session that comes on screen has no debt: the run
/// records the mode before its first judged call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Recording {
    /// Nothing is owed.
    #[default]
    Settled,
    /// A switch was made and its record waits for the session to be free.
    Owed,
}

/// What acts on the session.
#[derive(Debug, Default)]
pub(super) enum Job {
    /// Nothing: a message starts a run, Enter in the tree moves, Ctrl-O lists.
    #[default]
    Idle,
    /// A run is on.
    Run(Run),
    /// A shell line the person typed (`!cmd`) is running.
    Shell(Errand),
    /// The chat is connecting to another engine and moving the session onto it (`/model NAME`).
    Connect(Errand),
    /// An edit waits for the tree read that is out: its branch point is read from the tree after it.
    Edit(Edit),
    /// A move is out (a switch, a branch, an edit's or a retry's branch).
    Move(Move),
    /// The chat was quit behind a move (or behind the record of a mode switch it was owed): its token fired, and the chat
    /// ends once the move has returned or its grace has ended. A switch still owed at that point is written first, behind
    /// one more such move. Nothing else follows it.
    Leaving(Leaving),
}

/// A chat that ends behind a move: the exit it ends with, and which move it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Leaving {
    /// The exit the chat ends with: the first reason given stands.
    pub(super) exit: Exit,
    /// The move it waits for, which words that move's failure.
    pub(super) behind: Behind,
}

/// Which move a chat that is leaving waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Behind {
    /// A switch, a branch, an edit's or a retry's branch: its refusal is a row of the move's own.
    Move,
    /// The record of a permission mode switch ([`Then::Recorded`]): its refusal, or its drop, is the row that says the
    /// switch is not in the journal (`mode_not_recorded`).
    Record,
}

impl Behind {
    /// The move that `then` follows.
    const fn of(then: &Then) -> Self {
        match then {
            Then::Recorded => Self::Record,
            Then::Stand | Then::Send(_) | Then::Resume { .. } => Self::Move,
        }
    }
}

impl Job {
    /// Where the run is, for the key router.
    const fn turn(&self) -> Turn {
        match self {
            Job::Run(Run { cancel, .. })
            | Job::Shell(Errand { cancel, .. })
            | Job::Connect(Errand { cancel, .. }) => match cancel {
                Cancel::Armed(_) => Turn::Running,
                Cancel::Fired | Cancel::Leaving(_) => Turn::Cancelling,
            },
            Job::Idle | Job::Edit(_) | Job::Move(_) | Job::Leaving(_) => Turn::Idle,
        }
    }

    /// Whether the job holds the session: a run or a move has its lock, so a tree read waits for it.
    pub(super) const fn holds(&self) -> bool {
        match self {
            Job::Run(_) | Job::Shell(_) | Job::Connect(_) | Job::Move(_) | Job::Leaving(_) => true,
            Job::Idle | Job::Edit(_) => false,
        }
    }
}

/// A job the person asked for that is no model run, and that is on: a shell line (its task holds the session's lock until
/// it returns) or a move to another engine (its task connects first, and holds the lock only for the move). The UI's turn
/// for it ends when the task has returned and its result is drawn.
#[derive(Debug)]
pub(super) struct Errand {
    /// Whether the runtime has taken its action.
    pub(super) start: Taking,
    /// Its token, or that it fired.
    pub(super) cancel: Cancel,
}

impl Errand {
    /// An errand that its token `cancel` stops, asked of the runtime and not yet taken.
    pub(super) const fn new(cancel: CancellationToken) -> Self {
        Self {
            start: Taking::Asked,
            cancel: Cancel::Armed(cancel),
        }
    }
}

/// Whether the runtime has taken an errand's action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Taking {
    /// Asked, and the runtime has not taken the action yet: nothing runs, so a quit withdraws it and ends the chat.
    Asked,
    /// Taken: its task runs, and its end says how it ended or why it did not run.
    Taken,
}

impl Taking {
    /// The runtime took the action.
    #[must_use]
    pub(super) const fn taken(self) -> Self {
        match self {
            Taking::Asked | Taking::Taken => Taking::Taken,
        }
    }
}

/// The run that is on.
#[derive(Debug)]
pub(super) struct Run {
    /// What the run is: a model turn, or the compaction of the conversation.
    pub(super) doing: Doing,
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
    pub(super) const fn new(cancel: CancellationToken, doing: Doing) -> Self {
        Self {
            doing,
            start: Start::Asked,
            cancel: Cancel::Armed(cancel),
            question: Question::Closed,
            shows: Shows::Run,
        }
    }
}

/// What a run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Doing {
    /// A model turn: a prompt, or the last request sent again.
    Turn,
    /// The compaction of the conversation (`Session::compact`): the engine is asked for a summary, and no model turn runs.
    Compaction(By),
}

impl Doing {
    /// What the run is, for the mapper, which keeps no copy of the fact: the controller gives it with each event.
    pub(super) const fn running(self) -> Running {
        match self {
            Doing::Turn => Running::Turns,
            Doing::Compaction(_) => Running::Compaction,
        }
    }
}

/// Who asked for a compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
    /// The person, with `/compact`.
    Person,
    /// The chat, between turns, because the last prompt reached the share the file names.
    Policy,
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

/// What became of an automatic compaction that wrote no summary, for the policy (`context::Policy`).
///
/// ```text
///   NotYet      nothing before the kept turn to summarize         ── policy unchanged, no row
///   Unanswered  the engine gave no summary (any engine error)      ── policy unchanged: the next turn's end asks again
///   Unusable    the model answered and the answer cannot be used,
///               the person stopped it, or it cannot be told        ── policy Stopped until a compaction works
/// ```
///
/// One that worked is none of these: a compaction that works arms the policy by its own event, whoever asked for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unworked {
    /// The history held nothing before the kept turn yet (`nothing_to_compact`): a later turn's end may find something,
    /// so this is "not yet", not a failure, and no row says otherwise.
    NotYet,
    /// The summary request got no answer from the engine (it could not be reached, or the transport failed): the same
    /// request may be answered next time.
    Unanswered,
    /// The model answered the summary request unusably (empty, a tool call, cut, too long), or the person stopped it, or
    /// the run ended in a way no compaction does: the same request would end the same way at every turn's end.
    Unusable,
}

impl Unworked {
    /// What became of a compaction run that `finish` ended; `None` when it worked.
    pub(crate) fn of(finish: &Finish<Result<RunEnd, RunError>>) -> Option<Self> {
        match finish {
            Finish::Returned(Ok(end)) => match end.stop {
                CoreStop::Compacted => None,
                CoreStop::Cancelled
                | CoreStop::EndTurn
                | CoreStop::Length
                | CoreStop::TurnLimit
                | CoreStop::SlipLimit
                | CoreStop::RepeatLimit => Some(Self::Unusable),
            },
            Finish::Returned(Err(error)) => Some(match error {
                RunError::NothingToCompact { .. } | RunError::LastTurnAlone { .. } => Self::NotYet,
                RunError::SummaryFailed { .. }
                | RunError::Engine(_)
                | RunError::RateLimited { .. }
                | RunError::EngineUnavailable { .. }
                | RunError::EngineWithImages { .. } => Self::Unanswered,
                RunError::SummaryTooLong { .. }
                | RunError::SummaryCalled { .. }
                | RunError::SummaryEmpty
                | RunError::SummaryShort { .. }
                | RunError::SummaryCut
                | RunError::Journal(_)
                | RunError::Memory(_)
                | RunError::Inbox(_)
                | RunError::EngineNotRecorded { .. }
                | RunError::Busy { .. }
                | RunError::NothingToResume { .. }
                | RunError::ContextFull { .. }
                | RunError::ImagesNeedSight { .. }
                | RunError::ImageRefused { .. }
                | RunError::Unreadable { .. }
                | RunError::ApprovalTransport { .. }
                | RunError::PromptBlocked { .. }
                | RunError::Name(_) => Self::Unusable,
            }),
            Finish::Dropped => Some(Self::Unusable),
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
    /// A `/compact` typed after the run's turn ended on screen (the UI shows its turn running): it waits for the run to
    /// return, and the run's end draws nothing.
    Compaction,
    /// A `!` line sent after the run's turn ended on screen (the queue's next line, or one typed in that instant; the UI
    /// shows the command's turn running): it waits for the run to return and then runs as it would with nothing out, and
    /// the run's end draws nothing.
    Shell(String),
    /// A `/model NAME` typed after the run's turn ended on screen (the UI shows the switch's phase): it waits for the run
    /// to return and then connects, and the run's end draws nothing.
    Connect(String),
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
    /// The row it owes once it is done; none for a mode's record, which moves nothing.
    pub(super) owed: Option<Owed>,
    /// What the session said it did (`Branched`, `HeadSwitched`); `None` until that event is read, or when it was lost.
    pub(super) moved: Option<Moved>,
    /// Fired when the chat is quit while the move is out: the move's task gives it its grace from then on, and drops
    /// it if it has not returned by the grace's end (the core's move is cancel safe: the next open repairs the
    /// journal).
    pub(super) leave: CancellationToken,
}

impl Move {
    /// The chat is asked to end with `exit` once the move has returned: its grace starts, and what was to follow it is
    /// gone. The token fires only here, so a move given up at the end of its grace is always one the chat is leaving.
    #[must_use]
    pub(super) fn quit(self, exit: Exit) -> Job {
        self.leave.cancel();
        Job::Leaving(Leaving {
            exit,
            behind: Behind::of(&self.then),
        })
    }
}

/// What follows a move.
#[derive(Debug)]
pub(super) enum Then {
    /// The person stands at the new place: the tree read after the move draws it (the switch line, the path it went
    /// to). What the terminal sends meanwhile waits until it is drawn ([`Hold::Drawn`]), so a message typed then is
    /// drawn below it.
    Stand,
    /// An edit: the UI drew its fork rule and the text and runs its turn; the text is sent on the new head.
    Send(String),
    /// A retry: the fork rule from `from_turn` is drawn and the request sent again. What the terminal sends meanwhile
    /// waits for the retry's turn ([`Hold::Drawn`]), so a message typed then is queued behind it.
    Resume {
        /// The turn the retried request ended in.
        from_turn: u32,
    },
    /// Nothing: the move is the record of a permission mode switch (`Session::record_mode`), which draws nothing. What
    /// the terminal sends meanwhile waits for it ([`Hold::Drawn`]) and goes on when it lands; a refusal is a row that
    /// says the switch holds for this chat but a reopen may start in the mode before it.
    Recorded,
}

/// The row a move owes: the move's word and the bound the screen quoted for it (`None`: it quoted none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Owed {
    /// The move's word.
    pub(super) what: MoveKind,
    /// The bound the screen quoted.
    pub(super) quoted: Option<Tokens>,
}

/// A message from the terminal and the instant the input thread read it, on the runtime's clock: the instant a key was
/// typed, which an approval card's arming judges it by however long the message waited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Typed {
    /// The message.
    pub(super) message: Msg,
    /// When it was read.
    pub(super) at: Mono,
}

/// What the terminal sent while its input was held: handed to the UI, in order, once what it waited for is done, each
/// with the instant it was read.
#[derive(Debug, Default)]
pub(super) struct Waiting(Vec<Typed>);

impl Waiting {
    /// Keeps `typed` for later.
    pub(super) fn push(&mut self, typed: Typed) {
        self.0.push(typed);
    }

    /// The messages kept, in order.
    pub(super) fn into_typed(self) -> Vec<Typed> {
        self.0
    }

    /// Whether any message kept changes or sends the composer's text: a quit key that comes now is held behind it,
    /// to be judged once that text is on screen.
    pub(super) fn edits(&self) -> bool {
        self.0.iter().any(|typed| edits(&typed.message))
    }
}

/// What a held message is to a draft: what the terminal sent behind something that did not happen (a request wrong at
/// its turn, a move or an opening refused) goes back to the composer as text, and nothing else of it is replayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Drafted {
    /// It changes the composer's text: a character, a paste, a deletion, a new line, the chords that insert or delete.
    Text,
    /// It moves the composer's cursor (← → ↑ ↓ Home End, the line and word chords), ↑ and ↓ stepping the history where
    /// the text has no row to move to, as they would on the screen: what follows it lands where it was typed.
    Cursor,
    /// A plain Enter on the composer: it would send. It becomes a new line where text follows it, else it goes.
    Send,
    /// Not input to the composer but the terminal's own state (a resize, a focus change, a tick): handed on as it is.
    Terminal,
    /// Esc or Ctrl-C typed behind what did not happen, for the composer: replayed when a turn runs by the time it is
    /// replayed (it stops it, as the person typed it to), and dropped when none does (Ctrl-C would clear the text given
    /// back or end the chat, which they did not see).
    Interrupt,
    /// Not replayed: a key the composer does not use (Ctrl-D, which ends the chat; Ctrl-O, Tab, Page Up, Page Down, Ctrl-G,
    /// the chords it has no meaning for), and every key meant for the tree: the Ctrl-T that would open it, what would be
    /// typed into it, and the key that would close it.
    Dropped,
}

/// Where a held key would have gone: the composer, or the tree overlay a held Ctrl-T would have opened. A draft
/// starts at the composer: a request that holds the input is asked by a key that closes the overlay it came from, and
/// a key that asks one withdraws a list asked before it, so no overlay opens while the input is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// The composer has the keys.
    Composer,
    /// The tree overlay has them, until a key closes it.
    Tree,
}

/// What `message`, held while the keys went to `at`, is to a draft, and where the keys after it go. One match over
/// every kind of held input: a key is read as the composer or the tree overlay would have read it.
pub(super) fn drafted(message: &Msg, at: Place) -> (Drafted, Place) {
    match (message, at) {
        (Msg::Resize { .. } | Msg::Focus { .. } | Msg::Tick { .. } | Msg::Event(_), at) => {
            (Drafted::Terminal, at)
        }
        (Msg::Paste { .. }, Place::Composer) => (Drafted::Text, Place::Composer),
        (Msg::Paste { .. }, Place::Tree) => (Drafted::Dropped, Place::Tree),
        (Msg::Key(key), Place::Composer) => in_composer(*key),
        (Msg::Key(key), Place::Tree) => (Drafted::Dropped, in_tree(*key)),
    }
}

/// A held key the composer would have had: what it is to a draft, and where the keys after it go. The composer's own
/// table says what the key does to it ([`key_use`]); only Ctrl-T, which opens the tree overlay, is read here.
fn in_composer(key: Key) -> (Drafted, Place) {
    if key.code == KeyCode::Char('t') && key.mods.ctrl {
        return (Drafted::Dropped, Place::Tree);
    }
    let drafted = match key_use(key) {
        Some(KeyUse::Edits) => Drafted::Text,
        Some(KeyUse::Moves | KeyUse::Recalls) => Drafted::Cursor,
        Some(KeyUse::Sends) => Drafted::Send,
        None if is_interrupt_key(key) => Drafted::Interrupt,
        None => Drafted::Dropped,
    };
    (drafted, Place::Composer)
}

/// Where the keys after a held key the tree overlay would have had go: back to the composer after a key that closes it
/// (Esc, `q`, Ctrl-C, Ctrl-T, Ctrl-O, Enter on a node, `r` on an answer, `e` on a turn), else to it still.
fn in_tree(key: Key) -> Place {
    let plain = !key.mods.ctrl && !key.mods.alt;
    match key.code {
        KeyCode::Esc | KeyCode::Enter => Place::Composer,
        KeyCode::Char('c' | 't' | 'o') if key.mods.ctrl => Place::Composer,
        KeyCode::Char('q' | 'r' | 'R' | 'e') if plain => Place::Composer,
        KeyCode::Char(_)
        | KeyCode::Backspace
        | KeyCode::Delete
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Home
        | KeyCode::End
        | KeyCode::Tab
        | KeyCode::Up
        | KeyCode::Down
        | KeyCode::PageUp
        | KeyCode::PageDown => Place::Tree,
    }
}

/// Whether `message` changes, sends or may recall the composer's text: a paste, a key the composer types, deletes or
/// sends with ([`State::edits`]), or one that walks its history and takes a queued message back ([`State::recalls`]).
pub(super) fn edits(message: &Msg) -> bool {
    match message {
        Msg::Paste { .. } => true,
        Msg::Key(key) => State::edits(*key) || State::recalls(*key),
        Msg::Event(_) | Msg::Resize { .. } | Msg::Tick { .. } | Msg::Focus { .. } => false,
    }
}

/// What the terminal's input waits for while the session is live. One lane: input is held in one place or none. A held
/// state is made only from `Nothing` (what the terminal sends goes to the UI as it comes, so a key that asks a request
/// or starts a move comes only then, and a request that waited is taken out of the hold before it starts): no
/// transition goes from one held state to another.
#[derive(Debug, Default)]
pub(super) enum Hold {
    /// Nothing: what the terminal sends goes to the UI as it comes.
    #[default]
    Nothing,
    /// The move that is out is drawn first: a switch's or a branch's read lands, a retry's request is sent again.
    Drawn(Waiting),
    /// A request the person asked waits for the session to be free (a tree read, a run whose end is drawn and whose
    /// future has not returned): it goes then, checked against the tree as it is, and what the terminal sent since
    /// goes after it.
    Asked {
        /// What the person asked, bound to what the screen showed.
        want: Want,
        /// What the terminal sent since.
        waiting: Waiting,
    },
}

/// What a request asks, bound when its key was pressed to what the screen showed then: never a row number resolved
/// against a tree read since. The session it was asked in is the lanes' own ([`Lanes`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Want {
    /// Enter on a turn in the tree: go where the node's Enter went on screen (a switch to its head, a branch at it).
    Go(Target),
    /// `r` on an answer in the tree: a new head where its request ended, and the request sent again.
    Retry {
        /// Where the new head is made.
        at: EntryId,
        /// The turn the retried request ended in.
        from_turn: u32,
    },
    /// `r` on the tree's selection where the person left it, on where the conversation is: the answer where the
    /// conversation is when the request starts (the selection follows that node on screen, so a run that is out adds
    /// the answer it names).
    RetryHere,
    /// Enter on a card of the list: open its session in this one's place.
    Open(SessionId),
    /// `/new`: make a session in this folder in this one's place.
    New,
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

/// A tree read asked for.
#[derive(Debug, Default)]
pub(super) struct Request {
    /// The move it draws; `None` for a plain read (after a run, a session's first).
    pub(super) draws: Option<Draw>,
    /// Whether it shows the resume card.
    pub(super) card: bool,
    /// Whether the read must hydrate shed entries and compute full-tree prices (opening `/tree`, moves, resume card).
    pub(super) full: bool,
}

impl Request {
    /// A read that draws nothing but, with `card`, the resume card.
    pub(super) const fn plain(card: bool, full: bool) -> Self {
        Self {
            draws: None,
            card,
            full: full || card,
        }
    }

    /// A full hydrated read (for opening `/tree` when inactive entries are shed).
    pub(super) const fn full() -> Self {
        Self {
            draws: None,
            card: false,
            full: true,
        }
    }

    /// This request and `later` as one: the later move wins, a card or full hydration asked by either stays.
    #[must_use]
    pub(super) fn merge(self, later: Self) -> Self {
        let draws = match (self.draws, later.draws) {
            (Some(earlier), Some(later)) => Some(Draw {
                moved: later.moved.or(earlier.moved),
            }),
            (Some(draw), None) | (None, Some(draw)) => Some(draw),
            (None, None) => None,
        };
        Self {
            draws,
            card: self.card || later.card,
            full: self.full || later.full,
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
}

/// A move that stands somewhere, drawn from the tree read after it; input held for it ([`Hold::Drawn`]) is handed on
/// once the read lands.
#[derive(Debug)]
pub(super) struct Draw {
    /// What the session said the move did; `None` when its event was lost (the tree is drawn, the path is not).
    pub(super) moved: Option<Moved>,
}

/// The saved sessions' read: until the list is on screen, the text typed is the composer's, so a key that types after
/// Ctrl-O withdraws it; a key that moves in a list waits for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum List {
    /// None is out.
    #[default]
    Idle,
    /// It is out, and opens when it lands, then takes these keys (↑ ↓ Page Up, Page Down, Home, End pressed since
    /// Ctrl-O), in order, each with the instant it was read.
    Asked(Vec<Typed>),
    /// It is out, and is dropped when it lands: a key that types came after Ctrl-O.
    Withdrawn,
}

/// What a key from the terminal is to a list asked and not yet on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ForList {
    /// It changes or sends the composer's text, or it is Esc: the list is no longer wanted.
    Withdraws,
    /// It moves in a list, and the composer has the keys: it waits for the list.
    Browses(Key),
    /// Anything else: it goes on as it comes.
    Passes,
}

/// Whether a key went on or waits for the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Keyed {
    /// It goes on to the router and the UI.
    Passes,
    /// It waits for the list.
    Held,
}

impl List {
    /// A key that is `what` to a list not yet on screen came, read at `at`.
    #[must_use]
    pub(super) fn key(self, what: ForList, at: Mono) -> (Self, Keyed) {
        match (self, what) {
            // The keys it held were meant for a list the person then left: they go with it.
            (List::Asked(_), ForList::Withdraws) => (List::Withdrawn, Keyed::Passes),
            (List::Asked(mut keys), ForList::Browses(key)) => {
                keys.push(Typed {
                    message: Msg::Key(key),
                    at,
                });
                (List::Asked(keys), Keyed::Held)
            }
            (asked @ List::Asked(_), ForList::Passes) => (asked, Keyed::Passes),
            (
                quiet @ (List::Idle | List::Withdrawn),
                ForList::Withdraws | ForList::Browses(_) | ForList::Passes,
            ) => (quiet, Keyed::Passes),
        }
    }
}
