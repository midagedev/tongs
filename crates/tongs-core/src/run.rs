//! The loop (design §6): one user input to its end, with its limits, retries and cancellation.
//!
//! A host builds a [`Harness`] from a [`HarnessConfig`] (the store, id, clock and timer seats, the engines, their
//! facts and the [`Limits`]), makes or opens a [`Session`], reads its [`crate::events::EventStream`], and runs
//! [`Session::prompt`] or [`Session::resume_run`]. A session is a cloneable handle: a call made while a run is on is
//! [`RunError::Busy`], never queued.
//!
//! # A turn
//!
//! One model turn renders the active path's request (the projection, rendered and hashed only where it grew), sends it
//! to the session's engine with a sink that feeds the event stream, and journals the answer as an `assistant` entry
//! with its digest, its counts and its verdict (design §4.3). An answer without calls ends the run (`end_turn`, or
//! `length`). In M0 no tool is registered: each call is answered with the named error `unknown_tool`, a slip (design
//! §6.2, §6.4), and the run goes on to the next turn until its answer has no calls or a limit ends it.
//!
//! # States, cancellation and drop (design §6.2)
//!
//! `Ready → Rendering → Waiting → Streaming → Deciding → Ready`. Cancellation is by token; a dropped future is the
//! other, stated case.
//!
//! | state | the token fires | the future is dropped | the next call or open adds |
//! |---|---|---|---|
//! | Ready: the input's append | — | the line is whole, torn or absent | a torn line is cut |
//! | Rendering | the run ends `cancelled`; nothing was sent | (no await: cannot be dropped inside) | nothing |
//! | Waiting, Streaming | a `partial` entry, synced; the run ends `cancelled` | the connection closes; nothing written | nothing; `resume_run` sends the list again |
//! | a retry's wait | the run ends `cancelled`; nothing more is sent | nothing written | nothing |
//! | Deciding | the answer's entry is written; its calls get `tool: cancelled`, synced | the answer's line is whole, torn or absent | a torn line is cut; its calls get `not_run` |
//!
//! The run's last entry is synced however the run ends. A run future dropped inside a write (the only await of an M0
//! run that follows a change to the session) leaves the journal unsettled; the session's next call then reads the
//! journal again, repairs it (design §3.3, sending [`crate::events::Event::JournalRepaired`] when it changed
//! anything) and rebuilds what it keeps in memory before it runs. [`Harness::open_session`] does the same after the
//! session was dropped.
//!
//! # Retries (design §6.3)
//!
//! A refused attempt is sent again when no stream began: [`crate::engine::EngineError::Connect`], or `Http` 502,
//! 503 or 504. A retry waits the server's `Retry-After`, capped, else the next of [`Retries::after`] (1 s, then
//! 4 s); each is a [`crate::events::Wait::Retry`] event, and the wait is on the [`Timer`] seat, so a test waits no
//! wall time. An `Http` 400 of type `exceed_context_size_error` is [`RunError::ContextFull`]; every other failure ends
//! the run with its named error, a stream that began having journaled what arrived as a `partial` entry.

mod error;
mod harness;
mod input;
mod requests;
mod retry;
mod session;
mod timer;
mod turn;

pub use error::{ConfigError, RunError, SessionError};
pub use harness::{EventCapacity, Harness, HarnessConfig, Limits, SessionSpec};
pub use input::{RunEnd, Stop, UserInput};
pub use retry::Retries;
pub use session::Session;
pub use timer::{FixedTimer, Timer, TokioTimer};
