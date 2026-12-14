//! The run's errors (R3): a configuration a harness refuses, a session that cannot be made or opened, a run that
//! failed or was refused. Each `Display` is `<name>: <what> — <next step>` (design §12).

use super::retry::GaveUp;
use crate::compaction::Relief;
use crate::engine::{EngineError, EngineId, ServerError, kind_suffix};
use crate::entry::{CommandEntry, HeadName, Kind, NameError};
use crate::events::Refusal;
use crate::ids::{EntryId, SessionId};
use crate::inbox::InboxError;
use crate::journal::JournalError;
use crate::memory::MemoryError;
use crate::sight::Sight;
use crate::todo::TodoError;
use crate::tools::ToolError;
use crate::wire::WireError;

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
        "locked: session {session} is open in another client{} — close it there, or go on in another session (`tongs sessions` lists them)",
        crate::store::by(*.holder)
    )]
    Locked {
        /// The session.
        session: SessionId,
        /// The pid the lock file names as the holder's, when it names one ([`crate::store::StoreError::Locked`]).
        holder: Option<u32>,
    },
    /// This process holds the session's lock: a handle of it is still open in this process.
    #[error(
        "held_here: session {session} is still held by this process — close the other handle of it, or go on in another session"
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
    /// The inbox could not be attached: the file's end could not be read.
    #[error(transparent)]
    Inbox(#[from] InboxError),
    /// The spec's tool list cannot be made: a name the harness's tools lack ([`ToolError::UnknownTool`]) or one
    /// listed twice ([`ToolError::DuplicateTool`]).
    #[error(transparent)]
    Tools(#[from] ToolError),
    /// A person's edit of the todo list was refused: a number the list does not have, or a bound
    /// ([`crate::todo::TodoError`]).
    #[error(transparent)]
    Todo(#[from] TodoError),
    /// A request field failed wire validation (for example an extra field colliding with the active budget field).
    #[error(transparent)]
    Wire(#[from] WireError),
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
            | JournalError::ImageNotPut { .. }
            | JournalError::ImagesFull(_)
            | JournalError::NoBlobStore { .. }
            | JournalError::HeaderTooLarge { .. }
            | JournalError::EntryUnavailable { .. }) => Self::Journal(other),
        }
    }
}

/// The words of [`RunError::EngineWithImages`]: the engine's error as it came, then the hint, on the same line when the
/// error is one line and on its own line when the error has a newline in it.
fn hinted(error: &EngineError, images: usize) -> String {
    let said = error.to_string();
    let hint = format!(
        "hint: the request carried {images} image(s) — if this engine takes no images, set vision = false on it, then /edit before the call that made them"
    );
    if said.contains('\n') {
        format!("{said}\n{hint}")
    } else {
        format!("{said}; {hint}")
    }
}

/// Why a run failed or was refused (design §6.1). A run that failed after it started has journaled every entry it
/// wrote, its last one synced.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The engine failed; a stream that began left a `partial` entry holding what arrived.
    #[error(transparent)]
    Engine(EngineError),
    /// The server limited its clients (an `Http` 429 or 529) and kept on after the retries the run makes, or asked to wait
    /// longer than the run waits (design §6.3). The last refusal is as the engine sent it; nothing was journaled for any
    /// attempt, so the session stands as before the request and a later prompt sends it again.
    #[error("rate_limited: {}", refused(.error, .gave_up, Trouble::Limits))]
    RateLimited {
        /// The last refusal.
        error: Box<EngineError>,
        /// Why no retry followed it.
        gave_up: GaveUp,
    },
    /// The server failed for now (an `Http` 502, 503 or 504, or no response after the run was answered) and kept on after the
    /// retries the run makes, or asked to wait longer than the run waits (design §6.3). As [`RunError::RateLimited`], the
    /// session stands as before the request.
    #[error("engine_unavailable: {}", refused(.error, .gave_up, Trouble::Failed))]
    EngineUnavailable {
        /// The last refusal.
        error: Box<EngineError>,
        /// Why no retry followed it.
        gave_up: GaveUp,
    },
    /// The engine refused (400) a request that carried images, in words that do not say images are the cause
    /// ([`crate::engine::image_words`]): the engine's own error, as it came, and one hint that says what to try when the
    /// engine takes no images. A server believed to take images that says so in its own words is
    /// [`RunError::ImageRefused`].
    ///
    /// The hint is on the error's own line, after `; `, when the error is one line, which is what the `Display` rule of
    /// R3 asks of every error (`<name>: <what> — <next step>`). A server's message may have a newline in it, and then
    /// the error is several lines already: the hint goes on a line of its own after them, whole, so that it is never
    /// the tail of the server's last line.
    #[error("{}", hinted(.error, *.images))]
    EngineWithImages {
        /// The engine's error, as it came.
        error: EngineError,
        /// How many images the request carried.
        images: usize,
    },
    /// The journal could not be read or written; the session's next call repairs it before it runs.
    #[error(transparent)]
    Journal(#[from] JournalError),
    /// A notes file that a new session is to be told of cannot be used (over its bound, not text, not readable): the
    /// host read it when it made the session's notes, and nothing was written or sent.
    #[error(transparent)]
    Memory(#[from] MemoryError),
    /// The session's inbox was cut or cannot be read (design §7.8): the run ends at the boundary that found it, with what it
    /// journaled before.
    #[error(transparent)]
    Inbox(#[from] InboxError),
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
    /// The model answered the summary request with a tool call, or wrote one as text; nothing was written.
    #[error(
        "summary_called: the model answered the summary request with a tool call ({tools}), not a summary — nothing was changed; send /compact again, or try another model"
    )]
    SummaryCalled {
        /// The tools it named, `, `-joined, as the model wrote them (bounded); `written as text` for a call the model wrote
        /// in its text ([`crate::compaction::NotASummary::Marked`]).
        tools: String,
    },
    /// The model answered the summary request with no text; nothing was written.
    #[error(
        "summary_empty: the model answered the summary request with no text — nothing was changed; send /compact again, or try another model"
    )]
    SummaryEmpty,
    /// The model answered the summary request with a text too short to stand for the conversation, twice (the second
    /// ask has no successor); nothing was written. A call written as text is [`RunError::SummaryCalled`].
    #[error(
        "summary_short: the model answered the summary request with {chars} characters other than white space, too short to stand for the conversation — nothing was changed; send /compact again, or try another model"
    )]
    SummaryShort {
        /// How many characters other than white space the answer held (fewer than [`crate::compaction::MIN_SUMMARY_CHARS`]).
        chars: usize,
    },
    /// The summary hit the request's length limit before it ended; nothing was written.
    #[error(
        "summary_cut: the summary hit the length limit before it ended — nothing was changed; branch from an earlier turn, or compact sooner"
    )]
    SummaryCut,
    /// The engine refused the request as longer than its context (an `Http` 400 of type
    /// `exceed_context_size_error`). The next step is what the path allows ([`Relief`]): a compaction where there is
    /// something an answered request held to summarize, and otherwise only the ways that do not compact.
    #[error(
        "context_full: the engine refused the request as too long for its context: {} — {}",
        error.message,
        relief.advice()
    )]
    ContextFull {
        /// The engine's error, as sent.
        error: ServerError,
        /// What can follow, by the path the request was sent from.
        relief: Relief,
    },
    /// The path holds images and the session's engine takes none (the vision design §d), or nothing says it does: the
    /// request is not sent and nothing is written. It is refused before any input is appended.
    #[error(
        "images_need_sight: the path holds {count} images; {engine} takes none ({}) — switch back to an engine that takes images, or branch before entry {first}",
        sight.why()
    )]
    ImagesNeedSight {
        /// How many images the request would carry.
        count: usize,
        /// The engine that does not take them.
        engine: EngineId,
        /// The entry at which the first image joins the request: a branch before it has none.
        first: EntryId,
        /// Why the engine's sight is not "sees".
        sight: Sight,
    },
    /// The engine was believed to take images (declared or configured), and refused a request that carried them; the
    /// server's message is shown as it came.
    #[error(
        "image_refused: the engine refused a request that carried images: {} — set vision = false on this engine, then /edit before the call that made them",
        error.message
    )]
    ImageRefused {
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
    /// A `user_prompt` hook blocked the prompt before it entered the journal; nothing was written or sent.
    #[error(
        "prompt_blocked: hook `{hook}` blocked the prompt: {reason} — edit the prompt, adjust the hook, or start with --no-hooks"
    )]
    PromptBlocked {
        /// Name of the hook that blocked the prompt.
        hook: String,
        /// Reason shown to the person.
        reason: String,
    },
    /// The host asked that the journal say which engine the session runs on before the request ([`super::Session::use_engine`]),
    /// and that could not be done: nothing was sent. The request is a message, a retry or a compaction's summary, so the
    /// next step names all three.
    #[error(
        "engine_not_recorded: the journal could not record which engine the session runs on: {error} — nothing was sent; send the message, the retry or /compact again"
    )]
    EngineNotRecorded {
        /// Why the session could not be put on its engine.
        error: SwitchError,
    },
}

/// Why a session did not move onto another engine ([`super::Session::use_engine`]).
#[derive(Debug, thiserror::Error)]
pub enum SwitchError {
    /// A run or a command is on in this session; the call was refused, not queued.
    #[error("busy: a run is on in session {session} — wait for it to end, or stop it")]
    Busy {
        /// The session.
        session: SessionId,
    },
    /// The harness does not hold the engine: it was never given it ([`super::Harness::adopt`]).
    #[error("unknown_engine: the harness does not hold {engine} — adopt it first")]
    UnknownEngine {
        /// The engine asked for.
        engine: EngineId,
    },
    /// The journal could not be read or written; nothing was changed, and the session's next call repairs it.
    #[error(transparent)]
    Journal(#[from] JournalError),
}

impl From<SwitchError> for SessionError {
    /// A move that a host made as part of opening or making a session fails as that session's own error does.
    fn from(error: SwitchError) -> Self {
        match error {
            SwitchError::Busy { session } => Self::Busy { session },
            SwitchError::UnknownEngine { engine } => Self::UnknownEngine { engine },
            SwitchError::Journal(error) => Self::Journal(error),
        }
    }
}

/// Why a person's own command (`!cmd` in the chat, [`super::Session::run_command`]) did not run, or ran and was not
/// recorded: the two are different errors, so a host can never say a command that ran did not.
#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    /// A run or another command is on in this session; the call was refused, not queued.
    #[error("busy: a run is on in session {session} — wait for it to end, or stop it")]
    Busy {
        /// The session.
        session: SessionId,
    },
    /// The harness has no tools, so it has no executor to run a command on (a chat started with `--no-tools`).
    #[error(
        "no_shell: this harness runs no commands — start the chat without --no-tools, or run the command in your shell"
    )]
    NoShell,
    /// The command did not run: a line with nothing in it, a work folder that cannot be resolved, a process that could
    /// not be started.
    #[error(transparent)]
    Tool(#[from] ToolError),
    /// The journal could not be read or written before the command ran, so it did not run; the session's next call
    /// repairs it.
    #[error(transparent)]
    Journal(#[from] JournalError),
    /// The command ran, and its entry could not be written: it is not in the journal, so the model will not read it.
    /// The entry holds what it did, for the host to show.
    #[error(
        "command_not_recorded: the command ran, but the journal could not be written: {error} — the model will not read it; the session's next call repairs the journal"
    )]
    NotRecorded {
        /// What the command did: how it ended and its bounded output.
        entry: Box<CommandEntry>,
        /// Why it was not written.
        error: JournalError,
    },
}

/// The characters of a server's message a refusal quotes; the rest is cut.
// PIN(2026-12-12): a rate limit's message names the limit and the plan in a sentence or two,
// and an HTML page's start says what it is, so 200 characters hold it and a row stays one line.
const QUOTED_CHARS: usize = 200;

/// Which next step a refusal gets: the server is limiting its clients, or it failed.
#[derive(Clone, Copy)]
enum Trouble {
    /// A 429 or 529: wait, or send fewer requests at once.
    Limits,
    /// Any other: the server failed for now.
    Failed,
}

/// `text` in double quotes, cut at [`QUOTED_CHARS`] characters with `…` where it was.
fn quoted(text: &str) -> String {
    let text = text.trim();
    let mut kept: String = text.chars().take(QUOTED_CHARS).collect();
    if text.chars().count() > QUOTED_CHARS {
        kept.push('…');
    }
    format!("\"{kept}\"")
}

/// `1 retry`, `5 retries`.
fn retries_words(retries: u32) -> String {
    if retries == 1 {
        "1 retry".to_owned()
    } else {
        format!("{retries} retries")
    }
}

/// An engine error's `<name>: <what>` without its next step: the step of a stream's error is for a host that sends the
/// request again itself (`resume_run`), and a run that gave up its retries ends with its own, after its own count (else the next step would be said twice, the first one an embedder's).
fn said(error: &EngineError) -> String {
    let refusal = Refusal::of(error);
    match refusal.name() {
        Some(name) => format!("{name}: {}", refusal.what()),
        None => refusal.what().to_owned(),
    }
}

/// What a request that was retried no more leaves to say, for the middle and the end of [`RunError::RateLimited`] and
/// [`RunError::EngineUnavailable`]: what the server answered, how it ended, and the next step.
fn refused(error: &EngineError, gave_up: &GaveUp, trouble: Trouble) -> String {
    let what = match error {
        EngineError::Http { status, error, .. } => format!(
            "the server answered {status}{}: {}",
            kind_suffix(error),
            quoted(&error.message)
        ),
        EngineError::Connect { url, detail } => format!("no response from {url} ({detail})"),
        EngineError::StreamError { .. }
        | EngineError::StreamCut { .. }
        | EngineError::StreamStalled { .. }
        | EngineError::FirstTokenTimeout { .. }
        | EngineError::Cancelled { .. }
        | EngineError::Malformed { .. } => said(error),
    };
    let spent = match *gave_up {
        GaveUp::Exhausted { retries: 0, .. } => "no retry was allowed".to_owned(),
        GaveUp::Exhausted { retries, waited } => {
            format!("after {} over {}", retries_words(retries), waited.words())
        }
        GaveUp::Asked {
            asked,
            cap,
            retries: 0,
            ..
        } => format!(
            "it asked to wait {}, and a run waits at most {}",
            asked.words(),
            cap.words()
        ),
        GaveUp::Asked {
            asked,
            cap,
            retries,
            waited,
        } => format!(
            "after {} over {}, it asked to wait {}, and a run waits at most {}",
            retries_words(retries),
            waited.words(),
            asked.words(),
            cap.words()
        ),
    };
    let step = match (trouble, gave_up) {
        (Trouble::Limits, GaveUp::Exhausted { .. }) => {
            "wait a while and run again, or lower the number of requests the server takes at once"
                .to_owned()
        }
        (Trouble::Failed, GaveUp::Exhausted { .. }) => {
            "the server failed for now: run again once it is back, or look at its log".to_owned()
        }
        (Trouble::Limits, GaveUp::Asked { asked, .. }) => format!(
            "run again after the {} it asked, or lower the number of requests the server takes at once",
            asked.words()
        ),
        (Trouble::Failed, GaveUp::Asked { asked, .. }) => format!(
            "run again after the {} it asked, or look at the server's log",
            asked.words()
        ),
    };
    format!("{what} ({spent}) — {step}")
}

impl RunError {
    /// The error a request that was retried no more ends the run with: [`RunError::RateLimited`] for a 429 or 529, and
    /// [`RunError::EngineUnavailable`] for the rest (a 502, 503 or 504, or no response). `error` is the last refusal as the
    /// engine sent it.
    #[must_use]
    pub(crate) fn gave_up(error: EngineError, gave_up: GaveUp) -> Self {
        let error = Box::new(error);
        if matches!(
            *error,
            EngineError::Http {
                status: 429 | 529,
                ..
            }
        ) {
            Self::RateLimited { error, gave_up }
        } else {
            Self::EngineUnavailable { error, gave_up }
        }
    }

    /// What can follow a refusal as too long, when this is one ([`Relief`]); `None` for every other error.
    #[must_use]
    pub const fn relief(&self) -> Option<Relief> {
        if let Self::ContextFull { relief, .. } = self {
            Some(*relief)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The host puts the session on its engine before a message, a retry and a compaction's summary alike, so the next step
    /// of the one error they share is true for each of them.
    #[test]
    fn engine_not_recorded_gives_a_next_step_that_is_true_for_a_message_a_retry_and_a_compaction() {
        let error = RunError::EngineNotRecorded {
            error: SwitchError::Busy {
                session: SessionId::from_bytes([7; 16]),
            },
        };
        let text = error.to_string();
        let step = text.rsplit_once(" — ").map(|(_, step)| step);
        let step = step.unwrap_or_default();
        for asked in ["message", "retry", "/compact"] {
            assert!(
                step.contains(asked),
                "the next step names {asked}, one of the three requests that meet this error: {text}"
            );
        }
        assert!(
            !step.ends_with("send the message again"),
            "a compaction is not a message: {text}"
        );
    }
}
