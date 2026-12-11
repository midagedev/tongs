//! The run's errors (R3): a configuration a harness refuses, a session that cannot be made or opened, a run that
//! failed or was refused. Each `Display` is `<name>: <what> — <next step>` (design §12).

use crate::engine::{EngineError, EngineId, ServerError};
use crate::entry::{HeadName, Kind, NameError};
use crate::ids::{EntryId, SessionId};
use crate::journal::JournalError;
use crate::tools::ToolError;

/// A [`super::HarnessConfig`] the harness cannot run with.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// No engine was given.
    #[error("no_engine: the harness has no engine — add one with HarnessConfig::engine")]
    NoEngine,
    /// Two engines serve one `EngineId`.
    #[error(
        "duplicate_engine: two engines serve {engine} — give each EngineId one engine; facts and floors are kept per \
         EngineId"
    )]
    DuplicateEngine {
        /// The `EngineId` both serve.
        engine: EngineId,
    },
    /// An event capacity the event ring does not take.
    #[error(
        "event_capacity: {given} is not an event capacity (1 to {max}) — pick a capacity in that range"
    )]
    EventCapacity {
        /// The capacity given.
        given: usize,
        /// The largest capacity.
        max: usize,
    },
    /// A name the run writes broke its rule (a build defect, never the host's).
    #[error(transparent)]
    Name(#[from] NameError),
}

/// Why a session could not be made or opened.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The journal could not be made, read or repaired.
    #[error(transparent)]
    Journal(JournalError),
    /// Another client has the session open.
    #[error(
        "locked: session {session} is open in another client{} — close it there (`tongs sessions show` reads it)",
        crate::store::by(*.holder)
    )]
    Locked {
        /// The session.
        session: SessionId,
        /// The pid the lock file names as the holder's, when it names one ([`crate::store::StoreError::Locked`]).
        holder: Option<u32>,
    },
    /// This process holds the session's lock: a handle of it is still open in this process, or a command the process
    /// was starting still has a copy of the lock's descriptor for an instant.
    #[error(
        "held_here: session {session} is still held by this process — a command it is starting may keep the lock for an instant; try again, or close the other handle of it"
    )]
    HeldHere {
        /// The session.
        session: SessionId,
    },
    /// The spec names an engine the harness does not have.
    #[error(
        "unknown_engine: the harness has no engine {engine} — add it to the harness, or leave the spec's engine unset \
         for the harness's first"
    )]
    UnknownEngine {
        /// The engine named.
        engine: EngineId,
    },
    /// The spec's tool list cannot be made: a name the harness's tools lack ([`ToolError::UnknownTool`]) or one
    /// listed twice ([`ToolError::DuplicateTool`]).
    #[error(transparent)]
    Tools(#[from] ToolError),
    /// [`crate::run::Harness::record_facts`] on a harness with no fact store.
    #[error(
        "no_fact_store: this harness keeps no facts — configure one with HarnessConfig::fact_store (the CLI uses its \
         session store)"
    )]
    NoFactStore,
    /// A run is on in this session; the call was refused, not queued.
    #[error("busy: a run is on in session {session} — wait for run_ended, or cancel the run")]
    Busy {
        /// The session.
        session: SessionId,
    },
    /// `branch` at an entry where the conversation does not stand whole (design §6.1).
    #[error(
        "not_a_branch_point: entry {entry} is a {kind} that calls still wait on, or not on any path — branch at a \
         header, a user entry, an answer without calls, or the tool entry answering its turn's last call"
    )]
    NotABranchPoint {
        /// The entry.
        entry: EntryId,
        /// Its kind.
        kind: Kind,
    },
    /// `branch` at an entry the session does not hold.
    #[error(
        "unknown_entry: session {session} has no entry {entry} — pick an entry from the session's tree"
    )]
    UnknownEntry {
        /// The session.
        session: SessionId,
        /// The entry named.
        entry: EntryId,
    },
    /// `switch` to a head the session does not have.
    #[error(
        "unknown_head: session {session} has no head `{head}` — pick a head from the session's tree"
    )]
    UnknownHead {
        /// The session.
        session: SessionId,
        /// The head named.
        head: HeadName,
    },
    /// `branch` with a name a head already has: a `head` entry would move that head and leave its path unnamed.
    #[error(
        "head_exists: head `{head}` already names entry {at} — pick another name (the tree view offers a free one), \
         or switch to it"
    )]
    HeadExists {
        /// The head named.
        head: HeadName,
        /// The entry it names.
        at: EntryId,
    },
}

impl From<JournalError> for SessionError {
    /// A store's `locked` becomes [`SessionError::Locked`] and its `held_here` [`SessionError::HeldHere`], the two a host
    /// shows differently; every other journal
    /// error stays as it is.
    fn from(error: JournalError) -> Self {
        match error {
            JournalError::Store(crate::store::StoreError::Locked { session, holder }) => {
                Self::Locked { session, holder }
            }
            JournalError::Store(crate::store::StoreError::HeldHere { session }) => {
                Self::HeldHere { session }
            }
            other @ (JournalError::Store(_)
            | JournalError::Format(_)
            | JournalError::Tree(_)
            | JournalError::Path(_)
            | JournalError::Empty { .. }
            | JournalError::Unsettled { .. }
            | JournalError::HeaderTooLarge { .. }) => Self::Journal(other),
        }
    }
}

/// Why a run failed or was refused (design §6.1). A run that failed after it started has journaled every entry it
/// wrote, its last one synced.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The engine failed; a stream that began left a `partial` entry holding what arrived.
    #[error(transparent)]
    Engine(EngineError),
    /// The journal could not be read or written; the session's next call repairs it before it runs.
    #[error(transparent)]
    Journal(#[from] JournalError),
    /// A run is on in this session; the call was refused, not queued.
    #[error("busy: a run is on in session {session} — wait for run_ended, or cancel the run")]
    Busy {
        /// The session.
        session: SessionId,
    },
    /// `resume_run` on a path that does not end in a `user` or `tool` entry.
    #[error(
        "nothing_to_resume: session {session}'s path ends in a {last} entry, not a user or tool entry — send a prompt"
    )]
    NothingToResume {
        /// The session.
        session: SessionId,
        /// The kind of the path's last entry.
        last: Kind,
    },
    /// `compact` on a path whose projection holds fewer than two turns, the one there is (or none) ended on its answer: the
    /// kept turn would be all of it (design §8).
    #[error(
        "nothing_to_compact: session {session} sends fewer than two turns, and a compaction keeps the last one whole — keep talking, or compact later"
    )]
    NothingToCompact {
        /// The session.
        session: SessionId,
    },
    /// `compact` on a path whose one turn has no answer yet: it is the turn a compaction keeps, so nothing stands before
    /// it. It carries the name of [`RunError::NothingToCompact`], since a person reads one row; what differs is what to
    /// do, and a turn the engine refused as too long and that is alone does not fit however it is cut.
    #[error(
        "nothing_to_compact: session {session} sends one turn and it has no answer yet, and a compaction keeps the last turn whole; if the engine refused it as too long, it does not fit alone — branch from an earlier turn, start /new, or serve the model with a larger context"
    )]
    LastTurnAlone {
        /// The session.
        session: SessionId,
    },
    /// The engine failed the summary request; nothing was written.
    #[error(
        "summary_failed: the engine could not answer the summary request ({said}) — nothing was changed; send /compact again"
    )]
    SummaryFailed {
        /// The engine's error as a person reads it: its name and what happened.
        said: String,
    },
    /// The engine refused the summary request as longer than its context; nothing was written.
    #[error(
        "summary_too_long: the engine refused the summary request as too long for its context ({said}) — nothing was changed; branch from an earlier turn"
    )]
    SummaryTooLong {
        /// The engine's error as a person reads it: its name and what happened.
        said: String,
    },
    /// The model answered the summary request with a tool call; nothing was written.
    #[error(
        "summary_called: the model answered the summary request with a tool call ({tools}), not a summary — nothing was changed; send /compact again, or try another model"
    )]
    SummaryCalled {
        /// The tools it named, `, `-joined, as the model wrote them (bounded).
        tools: String,
    },
    /// The model answered the summary request with no text; nothing was written.
    #[error(
        "summary_empty: the model answered the summary request with no text — nothing was changed; send /compact again, or try another model"
    )]
    SummaryEmpty,
    /// The summary hit the request's length limit before it ended; nothing was written.
    #[error(
        "summary_cut: the summary hit the length limit before it ended — nothing was changed; branch from an earlier turn, or compact sooner"
    )]
    SummaryCut,
    /// The engine refused the request as longer than its context (an `Http` 400 of type
    /// `exceed_context_size_error`).
    #[error(
        "context_full: the engine refused the request as too long for its context: {} — compact, or branch earlier",
        error.message
    )]
    ContextFull {
        /// The engine's error, as sent.
        error: ServerError,
    },
    /// The engine could not read the model's call, twice (design §6.3; from M2a).
    #[error("unreadable: the engine could not read the model's call: {} — try another model", error.message)]
    Unreadable {
        /// The engine's error, as sent.
        error: ServerError,
    },
    /// The approver could not be reached (design §7.3): the call is `not_run`, and so is every later call of its
    /// turn.
    #[error(
        "approval_transport: the approver could not be reached: {detail} — reconnect the client that answers approvals"
    )]
    ApprovalTransport {
        /// What the transport said.
        detail: String,
    },
    /// A name the run writes broke its rule (a build defect, never the host's).
    #[error(transparent)]
    Name(#[from] NameError),
}
