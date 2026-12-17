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
use crate::tools::{FrozenRestoreError, FrozenWatchError, ToolError};
use crate::units::{Millis, Tokens};
use crate::wire::WireError;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("no_engine: the harness has no engine — add one with HarnessConfig::engine")]
    NoEngine,
    #[error(
        "duplicate_engine: two engines serve {engine} — give each EngineId one engine; facts and floors are kept per \
         EngineId"
    )]
    DuplicateEngine { engine: EngineId },
    #[error(
        "event_capacity: {given} is not an event capacity (1 to {max}) — pick a capacity in that range"
    )]
    EventCapacity { given: usize, max: usize },
    #[error(transparent)]
    Name(#[from] NameError),
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Journal(JournalError),
    #[error(
        "locked: session {session} is open in another client{} — close it there, or go on in another session (`tongs sessions` lists them)",
        crate::store::by(*.holder)
    )]
    Locked {
        session: SessionId,
        holder: Option<u32>,
    },
    #[error(
        "held_here: session {session} is still held by this process — close the other handle of it, or go on in another session"
    )]
    HeldHere { session: SessionId },
    #[error(
        "unknown_engine: the harness has no engine {engine} — add it to the harness, or leave the spec's engine unset \
         for the harness's first"
    )]
    UnknownEngine { engine: EngineId },
    #[error(transparent)]
    Inbox(#[from] InboxError),
    #[error(transparent)]
    Tools(#[from] ToolError),
    #[error(transparent)]
    Todo(#[from] TodoError),
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error(
        "no_fact_store: this harness keeps no facts — configure one with HarnessConfig::fact_store (the CLI uses its \
         session store)"
    )]
    NoFactStore,
    #[error("busy: a run is on in session {session} — wait for run_ended, or cancel the run")]
    Busy { session: SessionId },
    #[error(
        "not_a_branch_point: entry {entry} is a {kind} that calls still wait on, or not on any path — branch at a \
         header, a user entry, an answer without calls, or the tool entry answering its turn's last call"
    )]
    NotABranchPoint { entry: EntryId, kind: Kind },
    #[error(
        "unknown_entry: session {session} has no entry {entry} — pick an entry from the session's tree"
    )]
    UnknownEntry { session: SessionId, entry: EntryId },
    #[error(
        "unknown_head: session {session} has no head `{head}` — pick a head from the session's tree"
    )]
    UnknownHead { session: SessionId, head: HeadName },
    #[error(
        "head_exists: head `{head}` already names entry {at} — pick another name (the tree view offers a free one), \
         or switch to it"
    )]
    HeadExists { head: HeadName, at: EntryId },
}

impl From<JournalError> for SessionError {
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

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Engine(EngineError),
    #[error("rate_limited: {}", refused(.error, .gave_up, Trouble::Limits))]
    RateLimited {
        error: Box<EngineError>,
        gave_up: GaveUp,
    },
    #[error("quota_spent: {}", quota_spent_refusal(.error))]
    QuotaSpent { error: Box<EngineError> },
    #[error("engine_unavailable: {}", refused(.error, .gave_up, Trouble::Failed))]
    EngineUnavailable {
        error: Box<EngineError>,
        gave_up: GaveUp,
    },
    #[error("{}", hinted(.error, *.images))]
    EngineWithImages { error: EngineError, images: usize },
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error(transparent)]
    Memory(#[from] MemoryError),
    #[error(transparent)]
    Inbox(#[from] InboxError),
    #[error("busy: a run is on in session {session} — wait for run_ended, or cancel the run")]
    Busy { session: SessionId },
    #[error(
        "nothing_to_resume: session {session}'s path ends in a {last} entry, not a user or tool entry — send a prompt"
    )]
    NothingToResume { session: SessionId, last: Kind },
    #[error(
        "nothing_to_compact: session {session} sends fewer than two turns, and a compaction keeps the last one whole — keep talking, or compact later"
    )]
    NothingToCompact { session: SessionId },
    #[error(
        "nothing_to_compact: session {session} sends one turn and it has no answer yet, and a compaction keeps the last turn whole; if the engine refused it as too long, it does not fit alone — branch from an earlier turn, start /new, or serve the model with a larger context"
    )]
    LastTurnAlone { session: SessionId },
    #[error(
        "summary_failed: the engine could not answer the summary request ({said}) — nothing was changed; send /compact again"
    )]
    SummaryFailed { said: String },
    #[error(
        "summary_too_long: the engine refused the summary request as too long for its context ({said}) — nothing was changed; branch from an earlier turn"
    )]
    SummaryTooLong { said: String },
    #[error(
        "summary_called: the model answered the summary request with a tool call ({tools}), not a summary — nothing was changed; send /compact again, or try another model"
    )]
    SummaryCalled { tools: String },
    #[error(
        "summary_empty: the model answered the summary request with no text — nothing was changed; send /compact again, or try another model"
    )]
    SummaryEmpty,
    #[error(
        "summary_short: the model answered the summary request with {chars} characters other than white space, too short to stand for the conversation — nothing was changed; send /compact again, or try another model"
    )]
    SummaryShort { chars: usize },
    #[error(
        "summary_cut: the summary hit the length limit before it ended — nothing was changed; branch from an earlier turn, or compact sooner"
    )]
    SummaryCut,
    #[error(
        "context_full: the engine refused the request as too long for its context: {} — {}",
        error.message,
        relief.advice()
    )]
    ContextFull { error: ServerError, relief: Relief },
    #[error(
        "context_not_sent: the server counted the request at {counted} tokens over the {window}-token window, and the run sent nothing — {}",
        relief.advice()
    )]
    ContextNotSent {
        counted: Tokens,
        window: Tokens,
        relief: Relief,
    },
    #[error(
        "images_need_sight: the path holds {count} images; {engine} takes none ({}) — switch back to an engine that takes images, or branch before entry {first}",
        sight.why()
    )]
    ImagesNeedSight {
        count: usize,
        engine: EngineId,
        first: EntryId,
        sight: Sight,
    },
    #[error(
        "image_refused: the engine refused a request that carried images: {} — set vision = false on this engine, then /edit before the call that made them",
        error.message
    )]
    ImageRefused { error: ServerError },
    #[error("unreadable: the engine could not read the model's call: {} — try another model", error.message)]
    Unreadable { error: ServerError },
    #[error(
        "approval_transport: the approver could not be reached: {detail} — reconnect the client that answers approvals"
    )]
    ApprovalTransport { detail: String },
    #[error(transparent)]
    Name(#[from] NameError),
    #[error(
        "prompt_blocked: hook `{hook}` blocked the prompt: {reason} — edit the prompt, adjust the hook, or start with --no-hooks"
    )]
    PromptBlocked { hook: String, reason: String },
    #[error(
        "engine_not_recorded: the journal could not record which engine the session runs on: {error} — nothing was sent; send the message, the retry or /compact again"
    )]
    EngineNotRecorded { error: SwitchError },
    #[error(transparent)]
    FrozenBaseline(#[from] FrozenWatchError),
    #[error(transparent)]
    FrozenRestore(#[from] FrozenRestoreError),
}

#[derive(Debug, thiserror::Error)]
pub enum SwitchError {
    #[error("busy: a run is on in session {session} — wait for it to end, or stop it")]
    Busy { session: SessionId },
    #[error("unknown_engine: the harness does not hold {engine} — adopt it first")]
    UnknownEngine { engine: EngineId },
    #[error(transparent)]
    Journal(#[from] JournalError),
}

impl From<SwitchError> for SessionError {
    fn from(error: SwitchError) -> Self {
        match error {
            SwitchError::Busy { session } => Self::Busy { session },
            SwitchError::UnknownEngine { engine } => Self::UnknownEngine { engine },
            SwitchError::Journal(error) => Self::Journal(error),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error("busy: a run is on in session {session} — wait for it to end, or stop it")]
    Busy { session: SessionId },
    #[error(
        "no_shell: this harness runs no commands — start the chat without --no-tools, or run the command in your shell"
    )]
    NoShell,
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error(
        "command_not_recorded: the command ran, but the journal could not be written: {error} — the model will not read it; the session's next call repairs the journal"
    )]
    NotRecorded {
        entry: Box<CommandEntry>,
        error: JournalError,
    },
}

// PIN(2026-12-12): a rate limit's message names the limit and the plan in a sentence or two,
// and an HTML page's start says what it is, so 200 characters hold it and a row stays one line.
const QUOTED_CHARS: usize = 200;

#[derive(Clone, Copy)]
enum Trouble {
    Limits,
    Failed,
}

fn quoted(text: &str) -> String {
    let text = text.trim();
    let mut kept: String = text.chars().take(QUOTED_CHARS).collect();
    if text.chars().count() > QUOTED_CHARS {
        kept.push('…');
    }
    format!("\"{kept}\"")
}

fn retries_words(retries: u32) -> String {
    if retries == 1 {
        "1 retry".to_owned()
    } else {
        format!("{retries} retries")
    }
}

fn said(error: &EngineError) -> String {
    let refusal = Refusal::of(error);
    match refusal.name() {
        Some(name) => format!("{name}: {}", refusal.what()),
        None => refusal.what().to_owned(),
    }
}

fn quota_spent_refusal(error: &EngineError) -> String {
    let what = match error {
        EngineError::Http { status, error, .. } => format!(
            "the server answered {status}{}: {}",
            kind_suffix(error),
            quoted(&error.message)
        ),
        EngineError::Connect { .. }
        | EngineError::ContextFull(_)
        | EngineError::StreamError { .. }
        | EngineError::StreamCut { .. }
        | EngineError::StreamStalled { .. }
        | EngineError::FirstTokenTimeout { .. }
        | EngineError::Cancelled { .. }
        | EngineError::Malformed { .. } => said(error),
    };
    format!("{what} — the quota or balance is spent: renew or top up the plan, then run again")
}

fn refused(error: &EngineError, gave_up: &GaveUp, trouble: Trouble) -> String {
    let what = match error {
        EngineError::Http { status, error, .. } => format!(
            "the server answered {status}{}: {}",
            kind_suffix(error),
            quoted(&error.message)
        ),
        EngineError::Connect { url, detail } => format!("no response from {url} ({detail})"),
        EngineError::ContextFull(_)
        | EngineError::StreamError { .. }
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
        GaveUp::OutOfTime {
            asked,
            left,
            retries,
            waited,
        } => {
            let made = match retries {
                0 => String::new(),
                retries => format!("after {} over {}, ", retries_words(retries), waited.words()),
            };
            let left = Millis::new(left.get() / 1000 * 1000).words();
            match asked {
                Some(asked) => format!(
                    "{made}it asked to wait {}, and this run has {left} of its time limit left",
                    asked.words()
                ),
                None => format!(
                    "{made}this run has {left} of its time limit left, too little for another retry"
                ),
            }
        }
    };
    let step = match (trouble, gave_up) {
        (Trouble::Limits, GaveUp::Exhausted { .. } | GaveUp::OutOfTime { asked: None, .. }) => {
            "wait a while and run again, or lower the number of requests the server takes at once"
                .to_owned()
        }
        (Trouble::Failed, GaveUp::Exhausted { .. } | GaveUp::OutOfTime { asked: None, .. }) => {
            "the server failed for now: run again once it is back, or look at its log".to_owned()
        }
        (
            Trouble::Limits,
            GaveUp::Asked { asked, .. }
            | GaveUp::OutOfTime {
                asked: Some(asked), ..
            },
        ) => format!(
            "run again after the {} it asked, or lower the number of requests the server takes at once",
            asked.words()
        ),
        (
            Trouble::Failed,
            GaveUp::Asked { asked, .. }
            | GaveUp::OutOfTime {
                asked: Some(asked), ..
            },
        ) => format!(
            "run again after the {} it asked, or look at the server's log",
            asked.words()
        ),
    };
    format!("{what} ({spent}) — {step}")
}

impl RunError {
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

    #[must_use]
    pub const fn relief(&self) -> Option<Relief> {
        if let Self::ContextFull { relief, .. } | Self::ContextNotSent { relief, .. } = self {
            Some(*relief)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
