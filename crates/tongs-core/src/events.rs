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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    RunStarted {
        how: RunStart,
        engine: EngineId,
    },
    Noted {
        entry: EntryId,
        note: NoteKind,
        text: Arc<str>,
    },
    Received {
        entry: EntryId,
        from: Sender,
        offset: Offset,
        text: Arc<str>,
    },
    Checked {
        entry: Option<EntryId>,
        check: Arc<StopCheck>,
    },
    Hooked {
        event: HookEvent,
        hook: String,
        origin: HookOrigin,
        tool: Option<ToolName>,
        entry: Option<EntryId>,
        outcome: HookOutcome,
    },
    InboxRefused {
        offset: Offset,
        bytes: u64,
        refusal: Refusal,
    },
    TurnStarted {
        turn: u32,
    },
    Waiting {
        wait: Wait,
        since: UnixMillis,
    },
    FirstToken {
        waited: Millis,
    },
    TextDelta {
        text: Arc<str>,
    },
    ThoughtDelta {
        text: Arc<str>,
    },
    CallStart {
        index: u32,
        id: CallId,
        name: ToolName,
    },
    CallArgs {
        index: u32,
        piece: Arc<str>,
    },
    TurnEnded {
        turn: u32,
        entry: EntryId,
        end: TurnEnd,
        usage: Usage,
        reread: Option<Tokens>,
        verdict: Verdict,
        speed: Option<Speed>,
        model: Option<ModelName>,
    },
    Posted {
        call: CallId,
        turn: u32,
        text: Arc<str>,
    },
    Slip {
        call: CallId,
        tool: ToolName,
        error: ErrorName,
    },
    CallPlanned {
        call: CallId,
        tool: ToolName,
        effects: Vec<Effect>,
    },
    ApprovalRequested {
        call: CallId,
        request: Arc<ApprovalRequest>,
    },
    ApprovalDecided {
        call: CallId,
        answer: ApprovalAnswer,
    },
    CallStarted {
        call: CallId,
        tool: ToolName,
        allowance: Allowance,
    },
    CallFinished {
        call: CallId,
        tool: ToolName,
        entry: EntryId,
        outcome: CallOutcome,
        change: Option<Box<AppliedChange>>,
        todo: Option<Arc<TodoList>>,
    },
    RepeatBlocked {
        call: CallId,
        tool: ToolName,
    },
    SummaryAgain {
        why: Again,
        usage: Usage,
    },
    Compacted {
        entry: EntryId,
        summarized: u32,
        kept: Kept,
        usage: Usage,
    },
    CompactionStopped {
        refusal: Refusal,
    },
    RunEnded {
        stop: Stop,
        turns: u32,
    },
    RunFailed {
        refusal: Refusal,
    },
    JournalRepaired {
        cut: Bytes,
        calls: Vec<RepairedCall>,
        blobs_removed: u32,
    },
    Branched {
        head: HeadName,
        at: EntryId,
        entry: EntryId,
        price: Price,
    },
    HeadSwitched {
        from: HeadName,
        head: HeadName,
        to: EntryId,
        entry: EntryId,
        price: Price,
    },
    Lagged {
        dropped: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookOutcome {
    Added {
        head: String,
    },
    Blocked {
        head: String,
    },
    Asked {
        head: Option<String>,
    },
    Denied {
        head: String,
    },
    Rewritten {
        call: CallId,
        rewritten_arguments: String,
    },
    Filtered {
        call: CallId,
        original_bytes: usize,
        filtered_bytes: usize,
    },
    Continued {
        nth: u32,
        of: u32,
        head: String,
    },
    StopBoundReached {
        max: u32,
        head: String,
    },
    Failed {
        error: HookFailureKind,
        detail: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunStart {
    Prompt,
    Resume,
    Compaction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    RequestSent {
        reread_estimate: Option<Tokens>,
        first_token_limit: Option<Millis>,
    },
    Summary,
    Retry {
        attempt: u32,
        of: u32,
        after: Millis,
        cause: RetryCause,
        why: Refusal,
    },
    Approval {
        call: CallId,
    },
    Tool {
        call: CallId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryCause {
    Status(u16),
    Connect,
    Stream,
}

impl RetryCause {
    #[must_use]
    pub const fn status(self) -> Option<u16> {
        match self {
            Self::Status(status) => Some(status),
            Self::Connect | Self::Stream => None,
        }
    }

    #[must_use]
    pub const fn discards(self) -> bool {
        matches!(self, Self::Stream)
    }

    #[must_use]
    pub const fn limits(self) -> bool {
        matches!(self, Self::Status(429 | 529))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    Answered { finish: Option<String> },
    Partial { ended: Ended },
    Refused { error: ServerError },
    Empty { reask: Reask },
}
