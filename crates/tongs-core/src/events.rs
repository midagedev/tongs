mod call;
mod refusal;
mod stream;

use std::sync::Arc;

use crate::compaction::{Again, Kept};
use crate::engine::{CallId, CountRefusal, Counted, EngineId, ModelName, ServerError, ToolName};
use crate::entry::{Ended, ErrorName, HeadName, NoteKind, Reask};
use crate::hooks::{HookEvent, HookFailureKind, HookOrigin};
use crate::ids::EntryId;
use crate::inbox::{Offset, Sender};
use crate::journal::RepairedCall;
use crate::outcome::{CacheBreak, Usage, Verdict};
use crate::run::{Capacity, Price, Size, Stop, StopCheck};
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
    BudgetLifted {
        turn: u32,
        cap: Tokens,
        thought: Tokens,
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
        cache_break: Option<Box<CacheBreak>>,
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
    ImagesLetGo {
        count: usize,
        carried: usize,
    },
    ContextCounted {
        counted: Counted,
    },
    ContextOverflow {
        overflow: Overflow,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflowed {
    Refused,
    EmptyAtLength,
    Counted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    Compacts,
    Spent,
    Nothing,
}

impl Remedy {
    const fn words(self) -> &'static str {
        match self {
            Self::Compacts => "compacting once, then asking again",
            Self::Spent => {
                "after one compaction it happened again, so the turn ends: compact by hand (`/compact`), branch from an earlier turn, or serve the model with a larger context"
            }
            Self::Nothing => {
                "there is nothing to compact here, so the turn ends: branch from an earlier turn, start a new session, or serve the model with a larger context"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overflow {
    pub cause: Overflowed,
    pub request: Size,
    pub window: Capacity,
    pub remedy: Remedy,
}

impl Overflow {
    #[must_use]
    pub fn text(&self) -> String {
        let what = match self.cause {
            Overflowed::Refused => "the server refused the request as too long for its context",
            Overflowed::EmptyAtLength => {
                "the server ended an answer with nothing in it at its length limit, near its window"
            }
            Overflowed::Counted => {
                "the server counted the request at or over the window, so the run sent nothing"
            }
        };
        format!(
            "context_overflow: {what} — {}, {}; {}",
            self.request,
            self.window,
            self.remedy.words()
        )
    }
}

#[must_use]
pub fn let_go_text(count: usize, carried: usize) -> String {
    format!(
        "images_let_go: {count} earlier image(s) are no longer sent, to make room; the newest {carried} are"
    )
}

#[must_use]
pub fn counted_text(counted: &Counted) -> Option<String> {
    match counted {
        Counted::Tokens(_) | Counted::Refused(CountRefusal::NoRoute) => None,
        Counted::Refused(why) if why.ends_asking() => Some(format!(
            "context_count_absent: the server counted nothing ({why}) — tongs plans by its own estimate, the last prompt's count, on this engine until tongs exits"
        )),
        Counted::Refused(why) => Some(format!(
            "context_count_unavailable: the server counted nothing ({why}) — tongs plans by its own estimate, the last prompt's count"
        )),
    }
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
    Empty { reask: Reask, kept: bool },
}
