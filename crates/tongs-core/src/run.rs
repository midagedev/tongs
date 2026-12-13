//! The loop (design §6): one user input to its end, with its limits, retries and cancellation.
//!
//! A host builds a [`Harness`] from a [`HarnessConfig`] (the store, id, clock and timer seats, the engines, their
//! facts, the [`Limits`] and the [`Toolset`]), makes or opens a [`Session`], reads its
//! [`crate::events::EventStream`], and runs [`Session::prompt`] or [`Session::resume_run`]. A session is a cloneable
//! handle: a call made while a run is on is [`RunError::Busy`], never queued.
//!
//! Between runs a session moves on its tree (design §3.3, §6.1): [`Session::branch`] makes a head at a branch point,
//! [`Session::switch`] makes another head active, and the next prompt or resume runs on the head now active.
//! [`Session::tree`] is the tree for a person, and [`price`] / [`prices`] say what a request on a place of it would
//! read again ([`Price`]), in the verdict's words.
//!
//! A session lists its tools when it is made ([`SessionSpec::tools`], in the order given, taken from the harness's
//! [`Toolset`]) and the folders they may touch ([`SessionSpec::work`]). The list is written into the header and is
//! fixed for the session's life (design §7.6, D6): a reopened session sends the header's bytes again, and a tool the
//! harness no longer has is `unknown_tool`. The folders are not journaled; a host gives them again with
//! [`Harness::open_session_with`].
//!
//! # A turn
//!
//! One model turn renders the active path's request (the projection, rendered and hashed only where it grew), sends it
//! to the session's engine with a sink that feeds the event stream, and journals the answer as an `assistant` entry
//! with its digest, its counts and its verdict (design §4.3). An answer without calls ends the run (`end_turn`, or
//! `length`). An answer with calls has them answered one at a time, in order (the order, the write-ahead and what
//! stops the rest are in the `calls` module's docs): each call's arguments stay the server's string; the tool checks
//! them against its schema and plans the call, and a path outside the work folder is answered there, before any
//! approval; the approval gate runs it by the policy or by an earlier "always", or asks the host
//! ([`crate::events::Event::ApprovalRequested`], a [`crate::events::Wait::Approval`] wait,
//! [`crate::events::Event::ApprovalDecided`]); a call with an effect beyond reading has a `started` entry, synced,
//! before the effect; it runs with the run's token; its `tool` entry follows, synced after an effect. A turn whose
//! every call was `unknown_tool` or `bad_arguments` is a slip (design §6.2, §6.4); [`Limits::slips`] in a row end the
//! run. The same call with the same result [`Limits::repeats`] times in a row is answered `repeat_blocked` once; the
//! same call again ends the run `repeat_limit`. Nothing is rewound (D5).
//!
//! # States, cancellation and drop (design §6.2)
//!
//! `Ready → Rendering → Waiting → Streaming → Deciding → (Approving → Running, a call at a time) → Rendering … →
//! Ready`. Cancellation is by token; a dropped future is the other, stated case.
//!
//! | state | the token fires | the future is dropped | the next call or open adds |
//! |---|---|---|---|
//! | Ready: the input's append | — | the line is whole, torn or absent | a torn line is cut |
//! | Rendering | the run ends `cancelled`; nothing was sent | (no await: cannot be dropped inside) | nothing |
//! | Waiting, Streaming | a `partial` entry, synced; the run ends `cancelled` | the connection closes; nothing written | nothing; `resume_run` sends the list again; the next `prompt` writes a `cut` entry first |
//! | a retry's wait | the run ends `cancelled`; nothing more is sent | nothing written | nothing |
//! | Deciding | the answer's entry is written; its calls get `tool: cancelled`, synced | the answer's line is whole, torn or absent | a torn line is cut; its calls get `not_run` |
//! | Approving | the request is withdrawn from the host; the call and the turn's later calls get `cancelled`, synced; the run ends `cancelled` | the host's request is dropped; the call has no entry | its calls get `not_run` |
//! | Running | the process group is ended (term, then kill after a grace); the call gets `cancelled` (what the command wrote before is not kept), the later calls `cancelled`, synced | the process group is ended; the call has its synced `started` entry only | the started call gets `interrupted`, the later ones `not_run`; nothing runs again |
//! | between two calls | the next call gets `cancelled` before any effect, and so do the rest | the journal holds the answered calls | the rest get `not_run` |
//!
//! The run's last entry is synced however the run ends. A run future dropped inside a write, a host's answer or a
//! tool leaves calls without a `tool` entry, or a torn line; the session's next call then reads the journal again,
//! repairs it (design §3.3, sending [`crate::events::Event::JournalRepaired`] when it changed anything) and rebuilds
//! what it keeps in memory before it runs. [`Harness::open_session`] and [`Harness::open_session_with`] do the same
//! after the session was dropped. A `started` entry is the only record that an effect may have begun: a call it
//! names is settled `interrupted`, and no call is ever run again by tongs (D5).
//!
//! # Compaction (design §8)
//!
//! [`Session::compact`] is a run with no model turn. With the session between turns (its path ends in an answer
//! without calls) and two turns or more in what the projection sends, it asks the session's engine for a summary: the
//! projection and one user message, [`crate::compaction::INSTRUCTION`], sent as a [`crate::events::Wait::Summary`] that
//! does not stream. An answer with text and no calls that ended on its own is written as one `header` entry with
//! `why: compaction`, synced, and the run ends [`Stop::Compacted`]. A first answer that is a call with no text, a call
//! written as text or a text too short ([`crate::compaction::not_a_summary`]), or is cut at the length limit, is asked
//! once more ([`crate::compaction::SummaryTry`], [`crate::events::Event::SummaryAgain`]): the same request with one line
//! after the instruction and, but after a cut, `tool_choice` `none` where the request lists tools; the second answer's
//! verdict is final. A request that fails, is refused as too long, is answered with a call or with no text, with a text
//! too short, or is cut at its length limit is a named error ([`RunError::SummaryFailed`], [`RunError::SummaryTooLong`],
//! [`RunError::SummaryCalled`], [`RunError::SummaryEmpty`], [`RunError::SummaryShort`], [`RunError::SummaryCut`]); a
//! token that fires ends it [`Stop::Cancelled`]. None of them writes an entry, so the session stands as it did.
//!
//! # Retries (design §6.3)
//!
//! A refused attempt is sent again when no stream began: `Http` 429 or 529 (the server limits its clients) and 502, 503
//! or 504 (it failed for now), and [`crate::engine::EngineError::Connect`] once an earlier request of the run was
//! answered. So is a stream that began and then failed in a way that names load (an `error` event whose code is 429, 502,
//! 503, 504, 529 or 1305, or whose type is `rate_limit_error` or `overloaded_error`) or went silent for [`Limits::idle`] after its first delta
//! ([`crate::engine::EngineError::StreamStalled`]): a turn's calls run only from a journaled answer, so the request sent
//! again never runs a call twice, and the text the failed attempt streamed is announced as discarded
//! ([`crate::events::RetryCause::discards`]). Nothing else is: not another status, a cut, or an in-stream error that names
//! no load. A request gets at
//! most as many retries as [`Retries::after`] has waits (5, after 1, 2, 4, 8 and 16 s, each moved up to 20 % by the
//! [`Jitter`] seat), or waits the server's `Retry-After`, in seconds or as a date, when it is no longer than
//! [`Retries::retry_after_cap`] (60 s); a longer one is not waited for. Each retry is a [`crate::events::Wait::Retry`]
//! event, and the wait is on the [`Timer`] seat, so a test waits no wall time. A request that is retried no more ends
//! [`RunError::RateLimited`] (429, 529) or [`RunError::EngineUnavailable`] (the rest) and writes no entry: a refused
//! attempt is never journaled, and the retried request is byte for byte the one first sent, so the entries of a run that
//! got through after retries are those of one that did not retry, their `at` apart. An `Http` 400 of type `exceed_context_size_error`
//! is [`RunError::ContextFull`]; every other failure ends the run with its named error, a stream that began having
//! journaled what arrived as a `partial` entry (the last attempt's, when the retries ran out on a stream).
//!
//! An answer the engine could not read (an error that [`Retries::unreadable`] marks, as an `Http` 500 or in the
//! stream) is kept off the path as a `refused` entry, its turn ending [`crate::events::TurnEnd::Refused`], and the
//! request is sent once more: with `tool_choice: "required"` when the engine can constrain a call to every listed
//! tool, else after one context note, a user entry. A second in a row is [`RunError::Unreadable`] (design §6.3).

mod attempts;
mod calls;
mod check;
mod compact;
mod deadline;
mod error;
mod harness;
mod idle;
mod input;
mod jitter;
mod mail;
mod price;
mod repeats;
pub(crate) mod requests;
mod retry;
mod session;
mod site;
mod timer;
mod told;
mod tools;
mod turn;

pub use check::{NotChecked, PAGES, RETURNS, StopCheck};
pub use deadline::Deadline;
pub use error::{CommandError, ConfigError, RunError, SessionError, SwitchError};
pub use harness::{
    EventCapacity, Harness, HarnessConfig, Limits, STREAM_IDLE, SessionSpec, Toolset,
};
pub use input::{RunEnd, Stop, UserInput};
pub use jitter::{FixedJitter, Jitter, RandomJitter};
pub use price::{Cached, Price, price, prices};
pub use retry::{GaveUp, Retries, UnreadableMark};
pub use session::{CommandOutcome, HydratedSnapshot, Moved, Session, Snapshot, Unrecorded};
pub use timer::{FixedTimer, Timer, TokioTimer};
pub use told::PathNotes;
pub use turn::PROBED_READ_MARGIN;
