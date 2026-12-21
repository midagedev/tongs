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

#[derive(Debug)]
pub(super) enum Out {
    Live(Box<Lanes>),
    Open(Waiting),
    Ended(Exit),
}

impl Default for Out {
    fn default() -> Self {
        Out::Live(Box::default())
    }
}

impl Out {
    pub(super) fn turn(&self) -> Turn {
        match self {
            Out::Live(lanes) => lanes.job.turn(),
            Out::Open(_) | Out::Ended(_) => Turn::Idle,
        }
    }

    pub(super) const fn ending(&self) -> Option<Exit> {
        match self {
            Out::Ended(exit) => Some(*exit),
            Out::Live(_) | Out::Open(_) => None,
        }
    }

    pub(super) fn leaving_by_signal(&self) -> bool {
        match self {
            Out::Ended(exit) => exit.by_signal(),
            Out::Live(lanes) => lanes.job.leaving_by_signal(),
            Out::Open(_) => false,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Lanes {
    pub(super) job: Job,
    pub(super) reads: Reads,
    pub(super) list: List,
    pub(super) hold: Hold,
    pub(super) mode: Recording,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Recording {
    #[default]
    Settled,
    Owed,
}

#[derive(Debug, Default)]
pub(super) enum Job {
    #[default]
    Idle,
    Run(Run),
    Shell(Errand),
    Connect(Errand),
    Edit(Edit),
    Move(Move),
    Leaving(Leaving),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Leaving {
    pub(super) exit: Exit,
    pub(super) behind: Behind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Behind {
    Move,
    Record,
}

impl Behind {
    const fn of(then: &Then) -> Self {
        match then {
            Then::Recorded => Self::Record,
            Then::Stand | Then::Send(_) | Then::Resume { .. } => Self::Move,
        }
    }
}

impl Job {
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

    pub(super) const fn holds(&self) -> bool {
        match self {
            Job::Run(_) | Job::Shell(_) | Job::Connect(_) | Job::Move(_) | Job::Leaving(_) => true,
            Job::Idle | Job::Edit(_) => false,
        }
    }

    pub(super) const fn leaving_by_signal(&self) -> bool {
        match self {
            Job::Run(Run {
                cancel: Cancel::Leaving(exit),
                ..
            })
            | Job::Shell(Errand {
                cancel: Cancel::Leaving(exit),
                ..
            })
            | Job::Connect(Errand {
                cancel: Cancel::Leaving(exit),
                ..
            })
            | Job::Leaving(Leaving { exit, .. }) => exit.by_signal(),
            Job::Run(Run {
                cancel: Cancel::Armed(_) | Cancel::Fired,
                ..
            })
            | Job::Shell(Errand {
                cancel: Cancel::Armed(_) | Cancel::Fired,
                ..
            })
            | Job::Connect(Errand {
                cancel: Cancel::Armed(_) | Cancel::Fired,
                ..
            })
            | Job::Idle
            | Job::Edit(_)
            | Job::Move(_) => false,
        }
    }
}

#[derive(Debug)]
pub(super) struct Errand {
    pub(super) start: Taking,
    pub(super) cancel: Cancel,
}

impl Errand {
    pub(super) const fn new(cancel: CancellationToken) -> Self {
        Self {
            start: Taking::Asked,
            cancel: Cancel::Armed(cancel),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Taking {
    Asked,
    Taken,
}

impl Taking {
    #[must_use]
    pub(super) const fn taken(self) -> Self {
        match self {
            Taking::Asked | Taking::Taken => Taking::Taken,
        }
    }
}

#[derive(Debug)]
pub(super) struct Run {
    pub(super) doing: Doing,
    pub(super) start: Start,
    pub(super) cancel: Cancel,
    pub(super) question: Question,
    pub(super) shows: Shows,
}

impl Run {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Doing {
    Turn,
    Compaction(By),
}

impl Doing {
    pub(super) const fn running(self) -> Running {
        match self {
            Doing::Turn => Running::Turns,
            Doing::Compaction(_) => Running::Compaction,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
    Person,
    Policy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Start {
    Asked,
    Spawned,
    Started,
}

impl Start {
    #[must_use]
    pub(super) const fn taken(self) -> Self {
        match self {
            Start::Asked | Start::Spawned => Start::Spawned,
            Start::Started => Start::Started,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unworked {
    NotYet,
    Unanswered,
    Unusable,
}

impl Unworked {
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
                | RunError::QuotaSpent { .. }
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
                | RunError::ContextNotSent { .. }
                | RunError::ImagesNeedSight { .. }
                | RunError::ImageRefused { .. }
                | RunError::Unreadable { .. }
                | RunError::ApprovalTransport { .. }
                | RunError::PromptBlocked { .. }
                | RunError::FrozenBaseline(_)
                | RunError::FrozenRestore(_)
                | RunError::Name(_) => Self::Unusable,
            }),
            Finish::Dropped => Some(Self::Unusable),
        }
    }
}

#[derive(Debug)]
pub(super) enum Cancel {
    Armed(CancellationToken),
    Fired,
    Leaving(Exit),
}

impl Cancel {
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

    #[must_use]
    pub(super) fn leave(self, exit: Exit) -> Self {
        match self.fire() {
            Cancel::Armed(_) | Cancel::Fired => Cancel::Leaving(exit),
            leaving @ Cancel::Leaving(_) => leaving,
        }
    }

    pub(super) const fn stop(&self) -> Stop {
        match self {
            Cancel::Armed(_) => Stop::Done,
            Cancel::Fired | Cancel::Leaving(_) => Stop::Cancelled,
        }
    }
}

#[derive(Debug)]
pub(super) enum Question {
    Closed,
    Asked(oneshot::Sender<Decision>),
    Decided(Decision),
}

impl Question {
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

fn answer(reply: oneshot::Sender<Decision>, decision: Decision) {
    match reply.send(decision) {
        Ok(()) | Err(_) => {}
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Shows {
    Run,
    Prompt(String),
    Edit(Edit),
    Compaction,
    Shell(String),
    Connect(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Edit {
    pub(super) node: NodeId,
    pub(super) text: String,
}

#[derive(Debug)]
pub(super) struct Move {
    pub(super) then: Then,
    pub(super) owed: Option<Owed>,
    pub(super) moved: Option<Moved>,
    pub(super) leave: CancellationToken,
}

impl Move {
    #[must_use]
    pub(super) fn quit(self, exit: Exit) -> Job {
        self.leave.cancel();
        Job::Leaving(Leaving {
            exit,
            behind: Behind::of(&self.then),
        })
    }
}

#[derive(Debug)]
pub(super) enum Then {
    Stand,
    Send(String),
    Resume { from_turn: u32 },
    Recorded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Owed {
    pub(super) what: MoveKind,
    pub(super) quoted: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Typed {
    pub(super) message: Msg,
    pub(super) at: Mono,
}

#[derive(Debug, Default)]
pub(super) struct Waiting(Vec<Typed>);

impl Waiting {
    pub(super) fn push(&mut self, typed: Typed) {
        self.0.push(typed);
    }

    pub(super) fn into_typed(self) -> Vec<Typed> {
        self.0
    }

    pub(super) fn edits(&self) -> bool {
        self.0.iter().any(|typed| edits(&typed.message))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Drafted {
    Text,
    Cursor,
    Send,
    Terminal,
    Interrupt,
    Dropped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Composer,
    Tree,
}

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

pub(super) fn edits(message: &Msg) -> bool {
    match message {
        Msg::Paste { .. } => true,
        Msg::Key(key) => State::edits(*key) || State::recalls(*key),
        Msg::Event(_) | Msg::Resize { .. } | Msg::Tick { .. } | Msg::Focus { .. } => false,
    }
}

#[derive(Debug, Default)]
pub(super) enum Hold {
    #[default]
    Nothing,
    Drawn(Waiting),
    Tree(Waiting),
    Asked {
        want: Want,
        waiting: Waiting,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Want {
    Go(Target),
    Retry { at: EntryId, from_turn: u32 },
    RetryHere,
    Open(SessionId),
    New,
}

#[derive(Debug, Default)]
pub(super) enum Reads {
    #[default]
    Idle,
    Out {
        request: Request,
        then: Option<Request>,
    },
    Owed(Request),
}

#[derive(Debug, Default)]
pub(super) struct Request {
    pub(super) draws: Option<Draw>,
    pub(super) card: bool,
    pub(super) full: bool,
}

impl Request {
    pub(super) const fn plain(card: bool, full: bool) -> Self {
        Self {
            draws: None,
            card,
            full: full || card,
        }
    }

    pub(super) const fn full() -> Self {
        Self {
            draws: None,
            card: false,
            full: true,
        }
    }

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

    #[must_use]
    pub(super) fn after(self, earlier: Option<Self>) -> Self {
        match earlier {
            Some(earlier) => earlier.merge(self),
            None => self,
        }
    }
}

#[derive(Debug)]
pub(super) struct Draw {
    pub(super) moved: Option<Moved>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum List {
    #[default]
    Idle,
    Asked(Vec<Typed>),
    Withdrawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ForList {
    Withdraws,
    Browses(Key),
    Passes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Keyed {
    Passes,
    Held,
}

impl List {
    #[must_use]
    pub(super) fn key(self, what: ForList, at: Mono) -> (Self, Keyed) {
        match (self, what) {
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
