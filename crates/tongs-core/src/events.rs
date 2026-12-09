//! The events a host renders (design §12): one enum, [`Event`], the contract every surface is built on — the CLI's
//! line a turn, the terminal UI (a pure function of these events, design §11.4), ACP's `session/update`, the desktop
//! app. A surface needs nothing else to show a run as it happens; the journal is what it reads to show a session
//! at rest.
//!
//! # The grammar
//!
//! - **Boundaries.** A run is [`Event::RunStarted`], then its turns, then [`Event::RunEnded`] or
//!   [`Event::RunFailed`], sent once the session is free again: a call made on reading either is never `busy`. A model
//!   turn opens with [`Event::TurnStarted`] and closes with [`Event::TurnEnded`] when it journaled an entry (its
//!   answer, or a `partial`). A turn whose request was refused before any stream, or whose retry wait the token cut,
//!   has no `TurnEnded`: the run's last event follows. A run that ended before its first request has no turn.
//! - **Waits.** [`Event::Waiting`] names what is waited for ([`Wait`]) and the instant it began, from the clock seat,
//!   so a surface can show "how long so far" from its own ticks. A wait lasts until the run's next event.
//! - **Deltas** arrive as the engine streams them: [`Event::TextDelta`], [`Event::ThoughtDelta`],
//!   [`Event::CallStart`], [`Event::CallArgs`]; [`Event::FirstToken`] comes before the first.
//! - **Usage and verdict.** [`Event::TurnEnded`] carries the counts, the re-read tokens and the verdict (whose floor
//!   is inside it), and how the turn ended.
//! - **Refusals** carry a [`Refusal`]: the error's text, `<name>: <what> — <next step>`, as the CLI prints it and ACP
//!   sends it.
//!
//! # Back-pressure
//!
//! The stream is a bounded ring (the capacity is [`crate::run::Limits::events`]). The run never waits for a reader:
//! when a reader falls more than the capacity behind, its oldest events are dropped and it reads one
//! [`Event::Lagged`] with their count before the events it still holds. A slow host loses events, never the journal:
//! every entry is written whatever the readers do, and a surface that lagged re-reads the journal. No event is sent
//! while the session's state lock is held: the run owns its state while it runs, and the lock is taken only to hand
//! the state over.

mod refusal;
mod stream;

use std::sync::Arc;

use crate::engine::{CallId, EngineId, ToolName};
use crate::entry::{Ended, ErrorName};
use crate::ids::EntryId;
use crate::journal::RepairedCall;
use crate::outcome::{Usage, Verdict};
use crate::run::Stop;
use crate::units::{Bytes, Millis, Tokens, UnixMillis};

pub use refusal::Refusal;
pub(crate) use stream::Channel;
pub use stream::EventStream;

/// One event of a session (design §12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A run began: a prompt, or a resume.
    RunStarted {
        /// How it began.
        how: RunStart,
        /// The engine its requests go to.
        engine: EngineId,
    },
    /// A model turn began: its request is being made.
    TurnStarted {
        /// The turn, counted from 1 within the run.
        turn: u32,
    },
    /// A wait began.
    Waiting {
        /// What is waited for.
        wait: Wait,
        /// When the wait began, from the clock seat.
        since: UnixMillis,
    },
    /// The first delta of the turn's answer arrived.
    FirstToken {
        /// How long after the request was sent.
        waited: Millis,
    },
    /// Visible text, as it streams.
    TextDelta {
        /// The piece.
        text: Arc<str>,
    },
    /// Reasoning text, as it streams.
    ThoughtDelta {
        /// The piece.
        text: Arc<str>,
    },
    /// A tool call began streaming.
    CallStart {
        /// The call's index in the answer.
        index: u32,
        /// The call's id, as sent.
        id: CallId,
        /// The tool's name, as the model wrote it.
        name: ToolName,
    },
    /// A piece of a call's argument string.
    CallArgs {
        /// The call's index in the answer.
        index: u32,
        /// The piece, as sent.
        piece: Arc<str>,
    },
    /// A model turn ended: its entry is written.
    TurnEnded {
        /// The turn, counted from 1 within the run.
        turn: u32,
        /// The `assistant` entry, or the `partial` entry of an answer that did not finish.
        entry: EntryId,
        /// How the answer ended.
        end: TurnEnd,
        /// The counts the response reported.
        usage: Usage,
        /// `prompt − cached`, when counts came.
        reread: Option<Tokens>,
        /// The floor beside the counts.
        verdict: Verdict,
    },
    /// A call that could not be used was answered with a named error (design §6.4): a slip.
    Slip {
        /// The call.
        call: CallId,
        /// The tool it named.
        tool: ToolName,
        /// The error its `tool` entry carries (`unknown_tool` in M0).
        error: ErrorName,
    },
    /// The run ended by its own rule or by its token.
    RunEnded {
        /// Why it stopped.
        stop: Stop,
        /// The model turns it ran.
        turns: u32,
    },
    /// The run failed with a named error; the journal holds every entry it wrote.
    RunFailed {
        /// The error, as a person reads it.
        refusal: Refusal,
    },
    /// The journal was repaired (design §3.3): at open, or at the next call after a dropped run.
    JournalRepaired {
        /// The bytes of a torn last line that were cut.
        cut: Bytes,
        /// The calls the repair answered (`interrupted` or `not_run`), in call order.
        calls: Vec<RepairedCall>,
    },
    /// This reader fell behind and lost events; the journal lost nothing.
    Lagged {
        /// How many events it lost.
        dropped: u64,
    },
}

/// How a run began.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunStart {
    /// `prompt`: an input was appended.
    Prompt,
    /// `resume_run`: the path's end was sent again.
    Resume,
}

/// What a run waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The request is sent; its first token has not come (design §12, `request_sent`).
    RequestSent {
        /// The tokens the engine is predicted to re-read; `None` until a prediction is backed (M2a).
        reread_estimate: Option<Tokens>,
        /// When the run gives up on the first token; `None` while the adapter's own timeout is the only limit (M2a).
        first_token_limit: Option<Millis>,
    },
    /// A refused attempt is sent again after `after` (design §6.3, `retry`).
    Retry {
        /// The retry, counted from 1.
        attempt: u32,
        /// How long the run waits before it.
        after: Millis,
        /// What refused the attempt.
        why: Refusal,
    },
}

/// How a model turn's answer ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    /// The answer finished; `finish` is its finish reason as sent.
    Answered {
        /// `stop`, `length`, `tool_calls`, …; `None` when the stream carried none.
        finish: Option<String>,
    },
    /// The answer did not finish; a `partial` entry holds what arrived.
    Partial {
        /// Why it ended.
        ended: Ended,
    },
}
