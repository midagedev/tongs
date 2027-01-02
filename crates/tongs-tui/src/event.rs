use serde::{Deserialize, Serialize};

use crate::permission::{ApprovalMode, SandboxShown};
use crate::show::Show;
pub use crate::speed::{DecodeRate, Figures, RateSource, StatsCard, StatsRequest, StatsSession};
use crate::style::Scheme;
use crate::todo::TodoChange;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mono(pub u64);

impl Mono {
    #[must_use]
    pub fn since(self, earlier: Mono) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tokens(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "for", rename_all = "snake_case")]
pub enum WaitKind {
    FirstToken,
    Engine {
        reread: Tokens,
    },
    Tool {
        name: String,
    },
    Retry {
        attempt: u32,
        of: u32,
        after_ms: u64,
        why: RetryWhy,
    },
    Summary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryWhy {
    RateLimited,
    Unavailable,
    NoAnswer,
    StreamFailed,
}

impl RetryWhy {
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::RateLimited => "rate limited",
            Self::Unavailable => "server unavailable",
            Self::NoAnswer => "no answer",
            Self::StreamFailed => "stream failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum UiVerdict {
    Met,
    Missed,
    Displaced { why: String },
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    pub reread: Option<Tokens>,
    #[serde(default)]
    pub kept: Option<Tokens>,
    pub seconds: Option<u32>,
}

impl Price {
    #[must_use]
    pub fn held(self) -> Held {
        match self.cost() {
            Cost::Unknown => Held::Unknown,
            Cost::Warm(_) => Held::Warm,
            Cost::Cold(_) => Held::Cold,
        }
    }

    pub(crate) fn cost(self) -> Cost {
        let Some(tokens) = self.reread else {
            return Cost::Unknown;
        };
        let reread = Reread {
            tokens,
            seconds: self.seconds,
        };
        match (tokens, self.kept) {
            (Tokens(0), _) => Cost::Warm(Tail::Nothing),
            (_, Some(kept)) if kept >= tokens => Cost::Warm(Tail::Reads(reread)),
            (_, _) => Cost::Cold(reread),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reread {
    pub(crate) tokens: Tokens,
    pub(crate) seconds: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tail {
    Nothing,
    Reads(Reread),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cost {
    Unknown,
    Warm(Tail),
    Cold(Reread),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    Empty,
    Warm,
    Cold,
    Unknown,
}

impl Held {
    #[must_use]
    pub fn of(price: Price) -> Held {
        price.held()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CommandWrites {
    Confined { added: usize },
    Anywhere,
    Refused,
    NoTools,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartFacts {
    pub version: String,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ApprovalMode>,
    pub writes: CommandWrites,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub label: String,
    pub turn: u32,
    pub tokens: Option<Tokens>,
    pub price: Price,
    pub prompt: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCard {
    pub id: SessionId,
    pub title: String,
    pub folder: String,
    pub model: String,
    pub age_secs: u64,
    pub turns: u32,
    pub tokens: Option<Tokens>,
    pub price: Price,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub other_folders: u32,
    pub unrecorded: u32,
}

impl LeftOut {
    #[must_use]
    pub const fn total(self) -> u32 {
        self.other_folders.saturating_add(self.unrecorded)
    }

    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.total() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    Command {
        command: String,
        folder: Option<String>,
    },
    Mcp {
        server: String,
        arguments: String,
    },
    Diff {
        path: String,
        diff: String,
    },
    Other {
        summary: String,
    },
}

impl Ask {
    #[must_use]
    pub fn summary(&self) -> &str {
        match self {
            Ask::Command { command, .. } => command,
            Ask::Mcp { arguments, .. } => arguments,
            Ask::Diff { path, .. } => path,
            Ask::Other { summary } => summary,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stop", rename_all = "snake_case")]
pub enum Stop {
    Done,
    Cancelled,
    Cut { why: String },
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's `skip_serializing_if` calls with a reference"
)]
fn is_zero(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiImage {
    pub media: String,
    pub width: u32,
    pub height: u32,
    pub size: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case")]
pub enum ReadSpan {
    Range { first: usize, last: usize },
    Lines { lines: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFilter {
    pub hook: String,
    pub original_bytes: usize,
    pub filtered_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ToolOutcome {
    Done {
        exit: Option<i32>,
    },
    Failed {
        name: String,
    },
    Rejected,
    DeniedByRule,
    DeniedByHook {
        #[serde(default)]
        hook: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    PlanMode,
    NeedsApproval,
    Frozen,
    Cancelled,
    Interrupted,
    NotRun,
}

impl ToolOutcome {
    #[must_use]
    pub const fn says_why(&self) -> bool {
        match self {
            Self::Done { exit: Some(code) } => *code != 0,
            Self::Failed { .. } | Self::DeniedByRule | Self::Frozen => true,
            Self::Done { exit: None }
            | Self::Rejected
            | Self::DeniedByHook { .. }
            | Self::PlanMode
            | Self::NeedsApproval
            | Self::Cancelled
            | Self::Interrupted
            | Self::NotRun => false,
        }
    }

    #[must_use]
    pub const fn ran(&self) -> bool {
        match self {
            Self::Done { .. } | Self::Failed { .. } | Self::Cancelled | Self::Interrupted => true,
            Self::Rejected
            | Self::DeniedByRule
            | Self::DeniedByHook { .. }
            | Self::PlanMode
            | Self::NeedsApproval
            | Self::Frozen
            | Self::NotRun => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "says", rename_all = "snake_case")]
pub enum Reason {
    #[default]
    Unsaid,
    Said {
        line: String,
    },
    Sandbox {
        short: String,
        #[serde(default)]
        shorter: String,
    },
    Job {
        line: String,
    },
}

impl Reason {
    #[must_use]
    pub const fn is_unsaid(&self) -> bool {
        matches!(self, Self::Unsaid)
    }

    #[must_use]
    pub fn line(&self) -> Option<&str> {
        let line = match self {
            Self::Unsaid => return None,
            Self::Said { line } | Self::Job { line } => line,
            Self::Sandbox { short, .. } => short,
        };
        Some(line.as_str()).filter(|line| !line.trim().is_empty())
    }

    #[must_use]
    pub fn forms(&self) -> [&str; 2] {
        match self {
            Self::Unsaid => [""; 2],
            Self::Said { line } | Self::Job { line } => [line.as_str(), ""],
            Self::Sandbox { short, shorter } => [short.as_str(), shorter.as_str()],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum ShellEnd {
    Exited { code: i32 },
    Signaled { signal: i32 },
    TimedOut { after_ms: u64 },
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveKind {
    Switch,
    Branch,
    Retry,
    Resume,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeSnapshot {
    pub nodes: Vec<TreeNode>,
    pub active: NodeId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl Engine {
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            model: None,
            host: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum McpState {
    Running,
    Failed { why: String },
    Cancelled,
    Exited { why: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedTool {
    pub name: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCard {
    pub name: String,
    pub state: McpState,
    pub tools: usize,
    pub in_session: usize,
    pub skipped: Vec<SkippedTool>,
    pub list_changed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "listing", rename_all = "snake_case")]
pub enum McpListing {
    Off { flag: String },
    Servers(Vec<McpCard>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCommand {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRow {
    pub name: String,
    pub source: String,
    pub description: String,
    #[serde(default)]
    pub shadows_builtin: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlistedSkillRow {
    pub name: String,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedSkillRow {
    pub name: String,
    pub source: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowedSkillRow {
    pub name: String,
    pub source: String,
    pub by: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillListing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<String>,
    #[serde(default)]
    pub loaded: Vec<SkillRow>,
    #[serde(default)]
    pub unlisted: Vec<UnlistedSkillRow>,
    #[serde(default)]
    pub skipped: Vec<SkippedSkillRow>,
    #[serde(default)]
    pub shadowed: Vec<ShadowedSkillRow>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookRowKind {
    #[default]
    Note,
    Action,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRow {
    pub name: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    pub command: String,
    #[serde(default)]
    pub failed_last_run: bool,
    #[serde(default)]
    pub project: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UntrustedProjectHooks {
    pub path: String,
    pub short_hash: String,
    #[serde(default)]
    pub hooks: Vec<HookRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookListing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<String>,
    #[serde(default)]
    pub hooks: Vec<HookRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted_project: Option<UntrustedProjectHooks>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "edited", rename_all = "snake_case")]
pub enum Edited {
    Text { text: String },
    Unchanged,
    Kept { reason: String, next_step: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeptTurn {
    Answered,
    Unfinished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cut {
    Whole,
    Cut,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileListing {
    pub files: Vec<String>,
    pub cut: Cut,
    pub left_out: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobLine {
    pub number: u64,
    pub command: String,
    pub pid: u32,
    pub log: String,
    #[serde(default)]
    pub kept: bool,
    pub ran_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<JobLineEnd>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobLineEnd {
    pub words: String,
    #[serde(default)]
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum UiEvent {
    StartsWith {
        facts: StartFacts,
    },
    Opened {
        model: String,
        engine: String,
        folder: String,
        held: Held,
    },
    Engines {
        engines: Vec<Engine>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chosen: Option<String>,
    },
    ModeIs {
        mode: ApprovalMode,
        #[serde(default)]
        all_allowed: bool,
    },
    SandboxIs {
        shown: SandboxShown,
    },
    ModeRefused {
        reason: String,
        next_step: String,
    },
    Edited {
        edited: Edited,
    },
    McpListed {
        listing: McpListing,
    },
    Todo {
        change: TodoChange,
    },
    TodoRefused {
        reason: String,
        next_step: String,
    },
    MemoryListed {
        text: String,
    },
    Skills {
        skills: Vec<SkillCommand>,
    },
    SkillsListed {
        listing: SkillListing,
    },
    HooksListed {
        listing: HookListing,
    },
    StatsListed {
        card: StatsCard,
    },
    ShowIs {
        show: Show,
    },
    ConfigListed {
        text: String,
    },
    SetDone {
        text: String,
    },
    SetRefused {
        reason: String,
        next_step: String,
    },
    FilesListed {
        listing: FileListing,
    },
    FilesFailed {
        reason: String,
    },
    HistoryReading,
    HistoryRead {
        entries: Vec<String>,
    },
    HistoryFailed,
    // WHY: not a refusal: `id` is the name the machine's line leads with (the chat ends its row with it), and an empty
    // `next_step` is none.
    Note {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        reason: String,
        next_step: String,
    },
    Info {
        text: String,
    },
    SessionsListed {
        sessions: Vec<SessionCard>,
        #[serde(default, skip_serializing_if = "LeftOut::is_none")]
        left_out: LeftOut,
    },
    // WHY: a message from another program, sent as one the person typed: the host gives it only to a chat that
    // `takes_letters`.
    Letter {
        text: String,
    },
    TurnStarted,
    UpkeepStarted,
    TurnRestored,
    TextDelta {
        text: String,
    },
    TextDropped {
        bytes: usize,
    },
    ReasoningDelta {
        text: String,
    },
    ToolStarted {
        id: u64,
        name: String,
        command: Option<String>,
    },
    ToolRewritten {
        id: u64,
        hook: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    ToolFiltered {
        id: u64,
        filter: ToolFilter,
    },
    ToolFinished {
        id: u64,
        outcome: ToolOutcome,
        took_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<UiImage>,
        #[serde(default, skip_serializing_if = "Reason::is_unsaid")]
        reason: Reason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read: Option<ReadSpan>,
    },
    ShellRan {
        command: String,
        end: ShellEnd,
        output: String,
    },
    EngineSwitched {
        name: String,
        model: String,
        engine: String,
    },
    ApprovalRequested {
        id: u64,
        tool: String,
        ask: Ask,
        always: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guard: Option<String>,
    },
    Wait {
        kind: WaitKind,
        since: Mono,
    },
    WaitEnded,
    Refusal {
        reason: String,
        next_step: String,
    },
    Usage {
        reused: Option<Tokens>,
        reread: Option<Tokens>,
        verdict: Option<UiVerdict>,
    },
    CacheBreak {
        line: String,
    },
    Speed {
        figures: Figures,
    },
    MoveRead {
        what: MoveKind,
        reread: Tokens,
        quoted: Option<Tokens>,
    },
    Context {
        used: Tokens,
        window: Option<Tokens>,
        #[serde(default, skip_serializing_if = "is_zero")]
        images: u32,
    },
    ContextUnknown,
    Compacted {
        turns: u32,
        summary: Option<Tokens>,
        read: Option<Tokens>,
        kept: KeptTurn,
    },
    Forked {
        from_turn: u32,
        kept_tokens: Option<Tokens>,
    },
    TreeChanged {
        tree: TreeSnapshot,
    },
    Resumed {
        turns: u32,
        warm: Option<Tokens>,
        will_reread: Option<Tokens>,
        seconds: Option<u32>,
    },
    TurnEnded {
        stop: Stop,
    },
    SessionTitled {
        title: String,
    },
    UserMessage {
        text: String,
    },
    Noted {
        text: String,
    },
    Told {
        title: String,
        text: String,
    },
    Checked {
        line: String,
    },
    Hooked {
        line: String,
        #[serde(default)]
        kind: HookRowKind,
    },
    Jobs {
        jobs: Vec<JobLine>,
    },
    JobTail {
        number: u64,
        lines: Vec<String>,
    },
    SchemeIs {
        scheme: Scheme,
    },
    WorkspaceInfo {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_file: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price(reread: Option<u64>, kept: Option<u64>) -> Price {
        Price {
            reread: reread.map(Tokens),
            kept: kept.map(Tokens),
            seconds: Some(3),
        }
    }

    #[test]
    fn a_price_costs_one_thing_for_every_reread_and_kept_count_and_held_is_its_word() {
        let tail = |tokens| {
            Tail::Reads(Reread {
                tokens: Tokens(tokens),
                seconds: Some(3),
            })
        };
        let cold = |tokens| {
            Cost::Cold(Reread {
                tokens: Tokens(tokens),
                seconds: Some(3),
            })
        };
        for (reread, kept, cost) in [
            (None, None, Cost::Unknown),
            (None, Some(9_000), Cost::Unknown),
            (Some(0), None, Cost::Warm(Tail::Nothing)),
            (Some(0), Some(0), Cost::Warm(Tail::Nothing)),
            (Some(0), Some(9_000), Cost::Warm(Tail::Nothing)),
            (Some(5_000), None, cold(5_000)),
            (Some(5_000), Some(0), cold(5_000)),
            (Some(5_000), Some(4_999), cold(5_000)),
            (Some(5_000), Some(5_000), Cost::Warm(tail(5_000))),
            (Some(1_000), Some(9_000), Cost::Warm(tail(1_000))),
        ] {
            let price = price(reread, kept);
            assert_eq!(price.cost(), cost, "{price:?}");
            assert_eq!(
                price.held(),
                match cost {
                    Cost::Unknown => Held::Unknown,
                    Cost::Warm(_) => Held::Warm,
                    Cost::Cold(_) => Held::Cold,
                },
                "{price:?}: the word is the cost's"
            );
        }
    }
}
