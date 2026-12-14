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
//! - **Calls** (from M2a). After a turn whose answer holds calls, each call in order is
//!   `[Slip | CallPlanned [ApprovalRequested Waiting(Approval) ApprovalDecided] [CallStarted Waiting(Tool)] |
//!   RepeatBlocked] CallFinished`: exactly one [`Event::CallFinished`] a call, matching its `tool` entry, including
//!   the calls a stop answered `cancelled` or `not_run` without trying them. A call that does not run has no
//!   [`Event::CallStarted`]; one the policy or an earlier "always" lets through asks nothing. A tool's text for the
//!   model is in its `tool` entry; the event carries a bounded preview of it, or the error's text for a person.
//! - **Compaction.** `Session::compact` is a run of no model turn (design §8): [`Event::RunStarted`] with
//!   [`RunStart::Compaction`], a [`Wait::Summary`] (a [`Wait::Retry`] and a new `Summary` wait for each retry; a first
//!   answer that was a call with no text, a call written as text, a text too short, or was cut at the length limit, is
//!   [`Event::SummaryAgain`] and one more `Summary` wait, once), and then [`Event::Compacted`] when the compaction header is written, and [`Event::RunEnded`] with
//!   [`crate::run::Stop::Compacted`]. A cancelled request ends `Cancelled` and every other failure ends
//!   [`Event::RunFailed`]; neither writes an entry. The summary does not stream: no delta and no
//!   [`Event::FirstToken`] is sent, so a surface shows the wait and the written summary, not a model's turn.
//! - **The inbox** (design §7.8). A message that reached the run through its inbox is [`Event::Received`], and a line
//!   refused by name is [`Event::InboxRefused`]; both come at a turn boundary, before the turn's [`Event::TurnStarted`].
//!   A message's note is not also sent as [`Event::Noted`]: `received` is its event, and carries the sender.
//! - **The outbox** (design §7.9). A `tell` call that wrote its line is [`Event::Posted`], between its
//!   [`Event::CallPlanned`] and its [`Event::CallFinished`].
//! - **Heads** (from M1). [`Event::Branched`] and [`Event::HeadSwitched`] come between runs, never inside one, once
//!   the `head` entry is synced; each carries the price of the next request on the head now active. A head move
//!   that wrote nothing (a switch to the active head) sends nothing.
//!
//! # Back-pressure
//!
//! The stream is a bounded ring (the capacity is [`crate::run::Limits::events`]). The run never waits for a reader:
//! when a reader falls more than the capacity behind, its oldest events are dropped and it reads one
//! [`Event::Lagged`] with their count before the events it still holds. A slow host loses events, never the journal:
//! every entry is written whatever the readers do, and a surface that lagged re-reads the journal. No event is sent
//! while the session's state lock is held: the run owns its state while it runs, and the lock is taken only to hand
//! the state over.

mod call;
mod refusal;
mod stream;

use std::sync::Arc;

use crate::compaction::{Again, Kept};
use crate::engine::{CallId, EngineId, ModelName, ServerError, ToolName};
use crate::entry::{Ended, ErrorName, HeadName, NoteKind, Reask};
use crate::hooks::{HookEvent, HookFailureKind, HookOrigin};
use crate::ids::EntryId;
use crate::inbox::{Offset, Sender};
use crate::journal::RepairedCall;
use crate::outcome::{Usage, Verdict};
use crate::run::{Price, Stop, StopCheck};
use crate::speed::Speed;
use crate::todo::TodoList;
use crate::tools::{Allowance, AppliedChange, ApprovalRequest, Effect};
use crate::units::{Bytes, Millis, Tokens, UnixMillis};

pub(crate) use call::preview;
pub use call::{ApprovalAnswer, CallOutcome, PREVIEW};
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
    /// A `note` entry was written (design §7.6): context tongs says to the model, as a user-side message of its own. It
    /// comes after [`Event::RunStarted`] and before the turn whose request carries it.
    Noted {
        /// The `note` entry.
        entry: EntryId,
        /// Which note it is.
        note: NoteKind,
        /// The text, as stored and sent.
        text: Arc<str>,
    },
    /// A message of the session's inbox was delivered (design §7.8): its `message` note is written, at a turn boundary. It
    /// takes the place of [`Event::Noted`] for that note, which a surface would otherwise draw twice, and comes before the
    /// turn whose request carries it.
    Received {
        /// The `note` entry.
        entry: EntryId,
        /// Who sent it.
        from: Sender,
        /// The position just past its line in the inbox.
        offset: Offset,
        /// What it says, without the words the note adds for the model.
        text: Arc<str>,
    },
    /// The harness checked the turn's work before accepting its end (design §6.2, the stop check). When it wrote a `check`
    /// note this takes the place of [`Event::Noted`] for it, which a surface would otherwise draw twice; a check that did
    /// not run ([`StopCheck::NotChecked`]) writes none. It comes after the answer that ended the turn and before the
    /// next turn's request (a check that handed findings back) or the run's [`Event::RunEnded`].
    Checked {
        /// The `check` note, when one was written.
        entry: Option<EntryId>,
        /// What was checked, and what came of it.
        check: Arc<StopCheck>,
    },
    /// A lifecycle hook acted on the run or failed (a plain pass emits nothing).
    Hooked {
        /// Lifecycle event (`session_start`, `user_prompt`, `pre_tool`, `post_tool`, `stop`, `pre_compact`,
        /// `session_end`, `notify`).
        event: HookEvent,
        /// Raw name of the hook (without any origin suffix).
        hook: String,
        /// Whether the hook came from user config or a trusted repository file.
        origin: HookOrigin,
        /// Tool name for `pre_tool` and `post_tool`; `None` for other events.
        tool: Option<ToolName>,
        /// The `hook` journal entry written when the hook contributed model-facing text; `None` otherwise.
        entry: Option<EntryId>,
        /// What the hook did or how it failed.
        outcome: HookOutcome,
    },
    /// A line of the inbox was refused by name and skipped (design §7.8): the position moved past it and an `inbox`
    /// entry says so. It comes where a [`Event::Received`] would.
    InboxRefused {
        /// The position just past the line.
        offset: Offset,
        /// The line's size with its newline.
        bytes: u64,
        /// The refusal's text, `<name>: <what> — <next step>`.
        refusal: Refusal,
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
        /// The `assistant` entry, the `partial` entry of an answer that did not finish, or the `empty` entry of one that held
        /// nothing.
        entry: EntryId,
        /// How the answer ended.
        end: TurnEnd,
        /// The counts the response reported.
        usage: Usage,
        /// `prompt − cached`, when counts came.
        reread: Option<Tokens>,
        /// The floor beside the counts.
        verdict: Verdict,
        /// What the request measured of the engine; absent for a turn that did not finish an answer.
        speed: Option<Speed>,
        /// The model the response named, as sent: what the server says answered. `None` when it named none, and for a
        /// `partial` entry, whose stream did not finish.
        model: Option<ModelName>,
    },
    /// The model's `tell` call was written to the outbox (design §7.9): one line, as the launcher reads it. The call's
    /// [`Event::CallFinished`] follows.
    Posted {
        /// The call.
        call: CallId,
        /// The turn the call was made in.
        turn: u32,
        /// What was written to the outbox.
        text: Arc<str>,
    },
    /// A call that could not be used was answered with a named error (design §6.4): a slip, `unknown_tool` or
    /// `bad_arguments`. Its [`Event::CallFinished`] follows.
    Slip {
        /// The call.
        call: CallId,
        /// The tool it named.
        tool: ToolName,
        /// The error its `tool` entry carries.
        error: ErrorName,
    },
    /// A call was planned (design §7.2, `call_planned`): its tool is known, its arguments match the schema and every
    /// path in it lies under a granted root.
    CallPlanned {
        /// The call.
        call: CallId,
        /// Its tool.
        tool: ToolName,
        /// What it would do, in the order the tool lists it.
        effects: Vec<Effect>,
    },
    /// The host is asked to decide a call (design §7.3, `approval_needed`); a [`Wait::Approval`] follows, then
    /// [`Event::ApprovalDecided`].
    ApprovalRequested {
        /// The call.
        call: CallId,
        /// What the approver was handed: the effects that ask and what an "always" would cover.
        request: Arc<ApprovalRequest>,
    },
    /// The host's answer to an [`Event::ApprovalRequested`], or why none came.
    ApprovalDecided {
        /// The call.
        call: CallId,
        /// The answer.
        answer: ApprovalAnswer,
    },
    /// A call starts to run (`call_started`); a [`Wait::Tool`] follows. A call with an effect beyond reading has its
    /// `started` entry written and synced by now (design §6.2, D13).
    CallStarted {
        /// The call.
        call: CallId,
        /// Its tool.
        tool: ToolName,
        /// How the approval gate let it through.
        allowance: Allowance,
    },
    /// A call is answered (`call_finished`): its `tool` entry is written. Every call of an answer gets exactly one,
    /// in call order, whatever became of it.
    CallFinished {
        /// The call.
        call: CallId,
        /// The tool it named, as the model wrote it.
        tool: ToolName,
        /// Its `tool` entry.
        entry: EntryId,
        /// What became of it.
        outcome: CallOutcome,
        /// Bounded applied diff for a Done-ok `write` or `edit`; `None` for every other tool or outcome. Never enters
        /// the model's context or the journal.
        change: Option<Box<AppliedChange>>,
        /// The validated checklist a `todo` call wrote, from the call's final arguments; `None` for every other tool
        /// or outcome. Never enters the model's context or the journal.
        todo: Option<Arc<TodoList>>,
    },
    /// An identical call whose result came back [`crate::run::Limits::repeats`] times in a row was not run again, and
    /// the model was told so once (design §6.2); the next identical call ends the run [`Stop::RepeatLimit`].
    RepeatBlocked {
        /// The call.
        call: CallId,
        /// Its tool.
        tool: ToolName,
    },
    /// The first answer to a summary request was no summary one more ask mends (design §8): it was a tool call with no
    /// text (never run, never journaled), a call written as text or a text too short (neither is kept), or a summary cut
    /// at the request's length limit (its text is dropped). The request is sent once more, the same with one line after
    /// the instruction and, but after a cut, `tool_choice` `none` where it lists tools; the [`Wait::Summary`] of that
    /// request follows. There is never a second of this event in a compaction.
    SummaryAgain {
        /// What the first answer was.
        why: Again,
        /// The first request's counts, as its response reported them (none for a call the engine could not read): a
        /// surface that adds up a run's tokens adds these to the [`Event::Compacted`] that follows.
        usage: Usage,
    },
    /// A compaction header was written (design §8): the summary now stands for the history before the kept turn. It
    /// comes before the run's [`Event::RunEnded`].
    Compacted {
        /// The compaction `header` entry.
        entry: EntryId,
        /// The turns the summary covers.
        summarized: u32,
        /// What the turn kept after the summary is: one that ended on its answer, or the unfinished turn a refused,
        /// stopped or cut run left, which the compaction leaves as it was.
        kept: Kept,
        /// The summary request's counts, as the response reported them: its prompt is the size of the history it read
        /// (the turns before the kept one: the kept turn is not in the request).
        usage: Usage,
    },
    /// A run that compacts its own tool loop (design §8, "Inside a run") stopped doing so for the rest of the run: its
    /// summary request gave no summary (nothing was written), or the compaction it made did not bring the next request
    /// under the line. The run goes on; a request too long for the context is then refused by the engine, by name.
    CompactionStopped {
        /// Why, as a person reads it.
        refusal: Refusal,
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
        /// The blob files removed because no entry names them (an image written before the line that names it, which
        /// never came).
        blobs_removed: u32,
    },
    /// A head was made at an entry and is now active (design §6.1 `branch`): its `head` entry is written and synced,
    /// and the next prompt or resume runs on it.
    Branched {
        /// The new head.
        head: HeadName,
        /// The entry it names: where the branch starts.
        at: EntryId,
        /// The `head` entry that made it.
        entry: EntryId,
        /// What the next request on it reads again, before any new input.
        price: Price,
    },
    /// Another head is now active (design §6.1 `switch`): its `head` entry is written and synced, and the next prompt
    /// or resume runs on it.
    HeadSwitched {
        /// The head that was active.
        from: HeadName,
        /// The head now active.
        head: HeadName,
        /// The entry it names.
        to: EntryId,
        /// The `head` entry that moved it.
        entry: EntryId,
        /// What the next request on it reads again, before any new input.
        price: Price,
    },
    /// This reader fell behind and lost events; the journal lost nothing.
    Lagged {
        /// How many events it lost.
        dropped: u64,
    },
}

/// What a lifecycle hook did or how it failed (a plain pass emits no [`Event::Hooked`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookOutcome {
    /// The hook added context, feedback, or a compaction instruction.
    Added {
        /// Single-line head of the added text.
        head: String,
    },
    /// A `user_prompt` hook blocked the prompt before it entered the journal.
    Blocked {
        /// Single-line head of the block reason.
        head: String,
    },
    /// A `pre_tool` hook required an approval prompt.
    Asked {
        /// Optional single-line head of the ask reason.
        head: Option<String>,
    },
    /// A `pre_tool` hook denied the tool call.
    Denied {
        /// Single-line head of the deny reason.
        head: String,
    },
    /// A `pre_tool` hook rewrote the tool call's arguments and tongs re-planned the call.
    Rewritten {
        /// The call whose arguments were rewritten.
        call: CallId,
        /// Canonical JSON text of the rewritten arguments.
        rewritten_arguments: String,
    },
    /// A `post_tool` hook replaced a tool output with a shorter-or-equal text.
    Filtered {
        /// The call whose result was filtered.
        call: CallId,
        /// Byte length of the original tool output.
        original_bytes: usize,
        /// Byte length of the filtered text the model reads.
        filtered_bytes: usize,
    },
    /// A `stop` hook sent the model back to work (`nth` of `of`).
    Continued {
        /// Which return this is (1..=of).
        nth: u32,
        /// Maximum returns allowed per run.
        of: u32,
        /// Single-line head of the continue reason.
        head: String,
    },
    /// A `stop` hook wanted another turn, but the per-run stop bound was already reached.
    StopBoundReached {
        /// Maximum returns allowed per run.
        max: u32,
        /// Single-line head of the hook's reason.
        head: String,
    },
    /// The hook failed; the run continued and nothing printed reached the model.
    Failed {
        /// Typed failure category (`HookFailureKind::Timeout`, `Exit`, `BadOutput`, ...).
        error: HookFailureKind,
        /// Short single-line detail for the person.
        detail: String,
    },
}

/// How a run began.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunStart {
    /// `prompt`: an input was appended.
    Prompt,
    /// `resume_run`: the path's end was sent again.
    Resume,
    /// `compact`: the history was asked for a summary (design §8); no model turn runs.
    Compaction,
}

/// What a run waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The request is sent; its first token has not come (design §12, `request_sent`).
    RequestSent {
        /// At most the tokens the engine reads again, while it holds what the journal says it last held: the
        /// request's price ([`crate::run::Price::reread`]), `Some` only when reported counts and the reuse fact back
        /// one (an exact repeat, such as a retry); `None` otherwise, never a guess.
        reread_estimate: Option<Tokens>,
        /// When the run gives up on the first token (design §6.3): 30 s plus the whole request read cold at the
        /// engine's recorded prefill rate, its bytes standing for its tokens (a derived bound that errs long), with the
        /// read time multiplied for a rate a probe measured ([`crate::facts::EngineFacts::prefill`]); `None` without a
        /// rate, where the adapter's own timeout is the only limit.
        first_token_limit: Option<Millis>,
    },
    /// The summary request of a compaction is sent; its answer has not come (design §8). The answer does not stream.
    Summary,
    /// A refused attempt is sent again after `after` (design §6.3, `retry`).
    Retry {
        /// The retry, counted from 1.
        attempt: u32,
        /// How many retries the rule allows a request: this is `attempt` of `of`.
        of: u32,
        /// How long the run waits before it.
        after: Millis,
        /// What refused the attempt: a status, or no response.
        cause: RetryCause,
        /// The refusal's text.
        why: Refusal,
    },
    /// The host decides a call (design §7.3); [`Event::ApprovalDecided`] ends the wait.
    Approval {
        /// The call.
        call: CallId,
    },
    /// A call runs; [`Event::CallFinished`] ends the wait.
    Tool {
        /// The call.
        call: CallId,
    },
}

/// What refused an attempt that is sent again: the answer it got before any stream began, or none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryCause {
    /// An HTTP answer with this status: 429 or 529 (the server limits its clients), or 502, 503 or 504 (it failed for now).
    Status(u16),
    /// No answer: the connection was refused or reset after the run had been answered before.
    Connect,
    /// A stream that began and then failed for now: an `error` event that names load, or silence past the idle limit. What
    /// the attempt streamed is discarded and the same request goes again (design §6.3), so a consumer that kept the text
    /// of the turn clears it at this event ([`RetryCause::discards`]).
    Stream,
}

impl RetryCause {
    /// The HTTP status, when there was an answer.
    #[must_use]
    pub const fn status(self) -> Option<u16> {
        match self {
            Self::Status(status) => Some(status),
            Self::Connect | Self::Stream => None,
        }
    }

    /// Whether the attempt this retry follows had streamed part of an answer, which the retried request replaces: the one
    /// word a consumer that showed or kept that text asks.
    #[must_use]
    pub const fn discards(self) -> bool {
        matches!(self, Self::Stream)
    }

    /// Whether the server is limiting its clients (429, 529) and not failing: a person's next step differs.
    #[must_use]
    pub const fn limits(self) -> bool {
        matches!(self, Self::Status(429 | 529))
    }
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
    /// The engine could not read the model's call (design §6.3); a `refused` entry holds what arrived and the error.
    /// The run sends the request once more, then fails [`crate::run::RunError::Unreadable`].
    Refused {
        /// The engine's error, as sent.
        error: ServerError,
    },
    /// The model ended its turn by itself with no text and no call (finish reason `stop`); an `empty` entry holds it, off
    /// the path. A [`Reask::Asked`] answer is followed by an [`Event::Noted`] of kind `empty` and the turn's second
    /// request; the answer to that one, if it is empty too, ends the run ([`Reask::Twice`]). Its `usage` and `speed`
    /// are the attempt's own: each request counts as one.
    Empty {
        /// What the run does next.
        reask: Reask,
    },
}
