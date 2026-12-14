//! The view-model contract: everything the core tells the UI, in the UI's own types.
//!
//! `tongs-core`'s events are mapped onto [`UiEvent`] by the CLI (a later round); this crate depends on nothing of the
//! core, so the UI can be tested, replayed and reused (the desktop app, a recorded demo) without an engine. Every type
//! here serialises, because a recorded log of [`crate::Msg`] is how the UI is tested and demonstrated.

use serde::{Deserialize, Serialize};

use crate::permission::{ApprovalMode, SandboxShown};
use crate::show::Show;
pub use crate::speed::{DecodeRate, Figures, RateSource, StatsCard, StatsRequest, StatsSession};
use crate::style::Scheme;
use crate::todo::TodoChange;

/// A point on the UI's one monotonic clock, in milliseconds. The runtime counts it from its own start; the core of the
/// UI never reads a clock (design §11.4 names `Tick(Instant)`: `std`'s `Instant` can be neither stored in a log nor
/// built in a test, so the UI's clock is this value).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mono(pub u64);

impl Mono {
    /// Milliseconds from `earlier` to this instant, zero when `earlier` is later.
    #[must_use]
    pub fn since(self, earlier: Mono) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
}

/// A count of tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tokens(pub u64);

/// What the core waits for. The status line words it (`waiting: <what> (<elapsed>)`). A wait for the person's decision
/// on a tool call is not one of these: the UI holds that card itself, from [`UiEvent::ApprovalRequested`] to the
/// decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "for", rename_all = "snake_case")]
pub enum WaitKind {
    /// The request is sent and nothing has come back.
    FirstToken,
    /// The engine is re-reading a prefix it did not keep before it can answer.
    Engine {
        /// The tokens the engine will re-read.
        reread: Tokens,
    },
    /// A tool is running.
    Tool {
        /// The tool's name.
        name: String,
    },
    /// A request failed and is being tried again: the status row says `<why> · retry <attempt> of <of> in <after>`.
    Retry {
        /// The retry about to be made, counted from 1.
        attempt: u32,
        /// How many retries a request gets.
        of: u32,
        /// How long the retry waits before it goes, in milliseconds.
        after_ms: u64,
        /// What refused the attempt.
        why: RetryWhy,
    },
    /// The engine is asked for a summary of the conversation (`/compact`, or the automatic one): the answer does not
    /// stream, so this is the whole wait.
    Summary,
}

/// What refused the attempt a retry follows, in the words the status row and `tongs run` show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryWhy {
    /// The server limits its clients (429, 529).
    RateLimited,
    /// The server failed for now (502, 503, 504).
    Unavailable,
    /// The connection was refused or reset: no answer at all.
    NoAnswer,
    /// The answer began and then failed (an overloaded service's error, or silence): it is asked for again.
    StreamFailed,
}

impl RetryWhy {
    /// The words for it.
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

/// How a turn's reuse compares with what the cache policy predicted (design §4.3), in the words the UI shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum UiVerdict {
    /// Reuse met the floor.
    Met,
    /// Reuse fell below the floor with no named cause.
    Missed,
    /// The engine named why it did not reuse (`branch switch`, `evicted`, `compaction`).
    Displaced {
        /// The cause, as the engine or the loop named it.
        why: String,
    },
    /// Reuse fell below the floor on an engine others share.
    Unknown,
}

/// What it costs to move to a node: tokens the engine would re-read, what it keeps, and seconds once the engine's rate
/// is a fact. A price is an upper bound: the engine re-reads at most this many and may keep more than the core can prove,
/// so the UI writes it `up to 14k`. `reread` is `None` when the core has no reuse fact for the node (the root, or an
/// engine that does not report): the UI shows `?` and "price unknown", never a number it made up.
///
/// Whether the engine is warm is one question with one answer, [`Price::held`]: warm while it keeps at least as many of
/// the session's tokens as it may read again. Neither "nothing to re-read" (a server with a live-append slack re-reads at
/// least the slack, so that called every such engine cold with the whole session in its slot) nor "some kept" (that
/// called one warm which kept a few hundred of thousands) is the rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    /// Tokens to re-read, at most; zero where the engine still holds the state; `None` when unknown.
    pub reread: Option<Tokens>,
    /// Tokens the engine keeps of the session (the floor the reuse fact guarantees, zero where it backs none); `None`
    /// where the host does not say, which a price read from before the field existed does not.
    #[serde(default)]
    pub kept: Option<Tokens>,
    /// The same in seconds; `None` until the engine's rate is known.
    pub seconds: Option<u32>,
}

impl Price {
    /// Whether the engine holds the session the price is of: [`Held::Warm`] while `kept` is not below `reread` or there is
    /// nothing to re-read, [`Held::Cold`] when it may read again more than the kept count says it keeps, and
    /// [`Held::Unknown`] with no re-read count, never a guess. With something to re-read and no kept count (a price from
    /// before the field existed) nothing says warm, so it is cold. The session list, the tree, the opening picture and the
    /// resume card all read it here.
    ///
    /// The comparison is a design value (2026-12-11), not the reuse fact's own rule (a verdict is `met`
    /// when the re-read is within the slack): the word has to agree with what a person feels, and most of the prompt is
    /// not read again when nearly all of it is kept.
    #[must_use]
    pub fn held(self) -> Held {
        match self.cost() {
            Cost::Unknown => Held::Unknown,
            Cost::Warm(_) => Held::Warm,
            Cost::Cold(_) => Held::Cold,
        }
    }

    /// What moving to the node costs: the one rule every screen that words a price reads (the tree's column and footer,
    /// the move's mark, an edit's status rule, the session list's card and footer, the resume card), so none of them tells
    /// the same price another way. Only the words are each screen's own.
    pub(crate) fn cost(self) -> Cost {
        let Some(tokens) = self.reread else {
            return Cost::Unknown;
        };
        let reread = Reread {
            tokens,
            seconds: self.seconds,
        };
        match (tokens, self.kept) {
            // Nothing to read again is warm whatever the kept count says (and none says less).
            (Tokens(0), _) => Cost::Warm(Tail::Nothing),
            (_, Some(kept)) if kept >= tokens => Cost::Warm(Tail::Reads(reread)),
            (_, _) => Cost::Cold(reread),
        }
    }
}

/// What the engine may read again to take a turn, and how long that takes once its rate is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reread {
    /// At most this many tokens, more than none.
    pub(crate) tokens: Tokens,
    /// The same in seconds; `None` until the engine's rate is known.
    pub(crate) seconds: Option<u32>,
}

/// What a warm engine still reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tail {
    /// The engine holds the whole session: nothing is read again.
    Nothing,
    /// The engine keeps at least as many tokens as it may read again, and reads this tail.
    Reads(Reread),
}

/// What moving to a node costs, as [`Price::cost`] reads a price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cost {
    /// The core has no reuse fact: no number, and no claim that the move is cheap or dear.
    Unknown,
    /// The engine holds the session ([`Held::Warm`]).
    Warm(Tail),
    /// The engine may read again more than it keeps ([`Held::Cold`]).
    Cold(Reread),
}

/// What the opening picture says of the engine's state: the one fact about it that the picture states, once, before
/// the first message, in the pose of Gleed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    /// Nothing: a new session, which holds no conversation yet.
    Empty,
    /// A reopened session the engine can continue at once (the session list says `warm`).
    Warm,
    /// A reopened session the engine must read again (the session list says `cold`).
    Cold,
    /// A reopened session whose engine state the core does not know (the session list says `price unknown`): it holds
    /// a conversation, and the picture makes no claim about its heat.
    Unknown,
}

impl Held {
    /// What the price of a reopened session's next request says, as the session list reads it ([`Price::held`]).
    #[must_use]
    pub fn of(price: Price) -> Held {
        price.held()
    }
}

/// A node of the conversation tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

/// One node of a tree snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeNode {
    /// The node's id.
    pub id: NodeId,
    /// The parent; `None` for the root.
    pub parent: Option<NodeId>,
    /// A short label (the first words of the turn, or a branch name).
    pub label: String,
    /// The turn number on its path, counted from 1.
    pub turn: u32,
    /// Tokens on the path from the root through this node: the context a switch to it would hold; `None` when no
    /// count the engine reported covers it (the UI shows `?`, never a number it made up).
    pub tokens: Option<Tokens>,
    /// What switching to this node costs.
    pub price: Price,
    /// The person's message that opened this node's turn, whole; `None` for a node no person wrote (it cannot be
    /// edited into a branch).
    pub prompt: Option<String>,
}

/// A saved session, as the session list shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u64);

/// One card of the session list: what the session is, where, and what resuming it costs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCard {
    /// The session.
    pub id: SessionId,
    /// Its title (the first prompt's words, or a name it was given).
    pub title: String,
    /// The work folder, as the person would type it (`~/src/parser`); empty where the host leaves it out (the session
    /// list holds only the sessions of the folder the chat works in, and the header names that one), and then not
    /// drawn.
    pub folder: String,
    /// The model it last ran on; empty before its first request, and then not drawn.
    pub model: String,
    /// Seconds since it last changed, counted by the core when it listed the sessions (the UI has no wall clock).
    pub age_secs: u64,
    /// Turns on its active path.
    pub turns: u32,
    /// Tokens on its active path; `None` where no count the engine reported covers it.
    pub tokens: Option<Tokens>,
    /// What resuming it costs: zero re-read when the engine still holds it.
    pub price: Price,
}

/// The saved sessions the session list leaves out because they are not this folder's: counted, so the list can say they
/// exist and where to find them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    /// Sessions that were started in another folder.
    pub other_folders: u32,
    /// Sessions whose journal records no folder.
    pub unrecorded: u32,
}

impl LeftOut {
    /// How many sessions the list leaves out.
    #[must_use]
    pub const fn total(self) -> u32 {
        self.other_folders.saturating_add(self.unrecorded)
    }

    /// Whether the list leaves none out.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.total() == 0
    }
}

/// What a tool call that needs approval would do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    /// Run a command.
    Command {
        /// The command line, as the model wrote it.
        command: String,
        /// The folder it runs in, as the person would type it.
        folder: Option<String>,
    },
    /// Call a tool of an MCP server. An "always" answer covers the tool of that server whatever arguments it is given, so
    /// the card keeps the words that say so in view when it must cut what it shows.
    Mcp {
        /// The server's name.
        server: String,
        /// The arguments the model sent, as the card shows them (one line; the host made them safe to read).
        arguments: String,
    },
    /// Change a file.
    Diff {
        /// The file, relative to the work folder.
        path: String,
        /// The change as a unified diff (`@@` hunk headers, `+`, `-` and context lines).
        diff: String,
    },
    /// Anything else, in a few words.
    Other {
        /// What it would do.
        summary: String,
    },
}

impl Ask {
    /// The ask in one line: the command, the arguments, the path, or the summary.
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

/// Why a turn ended. Each one but `Done` leaves a calm mark under what streamed: the answer above is partial.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stop", rename_all = "snake_case")]
pub enum Stop {
    /// The answer is complete.
    Done,
    /// The turn was cancelled (the person pressed Esc, or the host stopped it); what streamed is a partial answer.
    Cancelled,
    /// The answer was cut short by something other than the person (`length limit`, `connection lost`).
    Cut {
        /// Why, in a few words.
        why: String,
    },
}

/// Whether a count is zero: a figure at zero is left out of a session log, so a log written before the figure existed
/// and one written without any are the same bytes.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's `skip_serializing_if` calls with a reference"
)]
fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// An image a tool call returned, as its row names it: the format, the size in pixels and the size of the file in words.
/// The bytes are in the session's blob files and are never an event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiImage {
    /// The format's short name: `png` or `jpeg`.
    pub media: String,
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
    /// The size of the file in words, as the core prints sizes: `94 KiB`.
    pub size: String,
}

/// What portion of a file a successful `read` call returned, read from the tool's own header line: a line range
/// (requested or cut short by the tool's limits) or the whole file's line count. Absent when unknown (empty file,
/// image, or a log written before read ranges were recorded); the UI never guesses a count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case")]
pub enum ReadSpan {
    /// The tool returned a bounded 1-based inclusive line range (`first..=last`), either requested or cut short.
    Range {
        /// First line returned (1-based).
        first: usize,
        /// Last line returned (1-based, inclusive).
        last: usize,
    },
    /// The tool returned the whole file and reported its line count.
    Lines {
        /// Line count reported by the tool.
        lines: usize,
    },
}

/// Summary of a `post_tool` result filter that shortened (or equal-length replaced) a tool's output text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFilter {
    /// Name of the hook that produced the filtered text.
    pub hook: String,
    /// Byte length of the original unfiltered tool output.
    pub original_bytes: usize,
    /// Byte length of the filtered text sent to the model.
    pub filtered_bytes: usize,
}

/// How a tool call ended. Only a call that ran and succeeded is drawn with a check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ToolOutcome {
    /// It ran to its end; a command's exit code, when it has one (non-zero is a failure).
    Done {
        /// The exit code.
        exit: Option<i32>,
    },
    /// It could not do its work (`not_found`, `timeout`): the tool's own name for the failure.
    Failed {
        /// The failure's name.
        name: String,
    },
    /// The person rejected it.
    Rejected,
    /// A deny rule of the config refused it before anyone was asked: it never ran.
    DeniedByRule,
    /// A `pre_tool` hook refused it before anyone was asked: it never ran. The hook name and optional reason
    /// are shown inline on the tool row itself (never a second hook row or a third reason row).
    DeniedByHook {
        /// Hook name (e.g. `"guard"`).
        #[serde(default)]
        hook: String,
        /// Optional single-line reason from the hook.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The chat was in plan mode, which runs nothing that changes anything: it never ran, and nobody was asked.
    PlanMode,
    /// The call would have asked and nobody could answer (a headless run, which has no one to ask): it never ran, and the
    /// model was told by name which mode or rule would let it.
    NeedsApproval,
    /// The call touched a frozen path (`--freeze` / `permissions.frozen`) in an unattended run: it never ran, the model
    /// was told the path is read-only in this run, and the run continued.
    Frozen,
    /// It was cancelled before it finished (the turn was stopped).
    Cancelled,
    /// It was stopped part-way by something other than the person.
    Interrupted,
    /// It never ran (an earlier call failed, or the turn ended first).
    NotRun,
}

impl ToolOutcome {
    /// Whether a row of this end is followed by the reason the host gives ([`Reason`]): a command that exited non-zero, a
    /// tool that failed by name and a call a deny rule refused, which names the rule. A call that succeeded has no such
    /// row, and one the person rejected, the chat's mode held back, the turn's end cancelled or cut short, or that never
    /// ran says all there is in its own row.
    #[must_use]
    pub const fn says_why(&self) -> bool {
        match self {
            Self::Done { exit: Some(code) } => *code != 0,
            Self::Failed { .. } | Self::DeniedByRule => true,
            Self::Done { exit: None }
            | Self::Rejected
            | Self::DeniedByHook { .. }
            | Self::PlanMode
            | Self::NeedsApproval
            | Self::Frozen
            | Self::Cancelled
            | Self::Interrupted
            | Self::NotRun => false,
        }
    }

    /// Whether the call ran, so that its time is one worth showing: a call that was refused or never reached is not.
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

/// What a call that failed says for itself, in one line the transcript draws dim under the call's row: the host reads it
/// off the call's result, so a person can tell a refusal from a typo without waiting for the model. It is for the person
/// only: the journal and the model's text do not hold it. A row that succeeded has none, whatever is sent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "says", rename_all = "snake_case")]
pub enum Reason {
    /// Nothing to add: the row says all there is.
    #[default]
    Unsaid,
    /// The call's own words: the last line a command wrote, or a tool error's first sentence (`no_match: …`).
    Said {
        /// The line, as the host read it; the UI neutralises it and cuts it to the width.
        line: String,
    },
    /// The sandbox may have refused the command.
    Sandbox {
        /// The short form of the sandbox's hint, in the core's own words: one sentence that names the sandbox, the
        /// work folder and the temp folder.
        short: String,
        /// The same sentence shorter, for a screen too narrow for `short`: it names the sandbox and the work folder.
        /// The row under the call takes the first of the two that fits the width ([`Reason::forms`]). Empty where the
        /// host sent none: the row has the one form.
        #[serde(default)]
        shorter: String,
    },
}

impl Reason {
    /// Whether the call has nothing to add to its row.
    #[must_use]
    pub const fn is_unsaid(&self) -> bool {
        matches!(self, Self::Unsaid)
    }

    /// The longest form of what the call has to say, for a place that shows it whole (the call's entry); a blank one is
    /// none.
    #[must_use]
    pub fn line(&self) -> Option<&str> {
        let line = match self {
            Self::Unsaid => return None,
            Self::Said { line } => line,
            Self::Sandbox { short, .. } => short,
        };
        Some(line.as_str()).filter(|line| !line.trim().is_empty())
    }

    /// The forms the row under the call may draw, the longest first: a call's own words in their one form, the sandbox's
    /// hint in its two. The row is the first that fits the width, and where none does the last, cut; one that is blank is
    /// skipped.
    #[must_use]
    pub fn forms(&self) -> [&str; 2] {
        match self {
            Self::Unsaid => [""; 2],
            Self::Said { line } => [line.as_str(), ""],
            Self::Sandbox { short, shorter } => [short.as_str(), shorter.as_str()],
        }
    }
}

/// How a command the person ran (`!cmd`) ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum ShellEnd {
    /// It exited with this code.
    Exited {
        /// The exit code (non-zero is a failure).
        code: i32,
    },
    /// A signal ended it.
    Signaled {
        /// The signal's number.
        signal: i32,
    },
    /// The timeout passed and the command was ended.
    TimedOut {
        /// The timeout that applied, in milliseconds.
        after_ms: u64,
    },
    /// The person stopped it.
    Cancelled,
}

/// What moved the conversation before a run, in the word the row under the run's meter names it by. The word comes
/// from what a journal keeps, so a replayed turn names its move as the live one did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveKind {
    /// Another head was made active (`switch`).
    Switch,
    /// A new branch whose run a message opened: an edit, or a message sent from a turn picked in the tree.
    Branch,
    /// A new branch whose run asks a turn's message again (`r` in the tree).
    Retry,
    /// The session was opened again.
    Resume,
}

/// The conversation tree as the core sees it now. Parents come before their children.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeSnapshot {
    /// The nodes.
    pub nodes: Vec<TreeNode>,
    /// The node the conversation is at.
    pub active: NodeId,
}

/// An engine of the config file, as `/model` offers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    /// Its name, as the file spells it.
    pub name: String,
}

/// How one MCP server stands, as `/mcp` words it. Each variant owns what exists in that state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum McpState {
    /// It answered its start and takes calls.
    Running,
    /// It could not start; `why` is the error as the core writes it, name and way out.
    Failed {
        /// The error.
        why: String,
    },
    /// The person cancelled its start before it answered.
    Cancelled,
    /// It started, and has stopped since; `why` is the reason every call to its tools fails with.
    Exited {
        /// The reason.
        why: String,
    },
}

/// A tool a server listed that the chat does not offer, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedTool {
    /// The tool's name as the server listed it (the head, when it is long).
    pub name: String,
    /// Why it was skipped, as the core writes it.
    pub why: String,
}

/// One server of the config file, as `/mcp` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCard {
    /// The server's name.
    pub name: String,
    /// How it stands now.
    pub state: McpState,
    /// How many of its tools the chat offers; none for a server that did not start.
    pub tools: usize,
    /// How many of those the session open now has: its header lists them, and a session made before the server listed
    /// them never offers the model the rest. The same as `tools` for a session made now.
    pub in_session: usize,
    /// The tools it listed that the chat does not offer.
    pub skipped: Vec<SkippedTool>,
    /// How many `notifications/tools/list_changed` it sent: counted, and never applied.
    pub list_changed: u64,
}

/// What `/mcp` lists: servers, or why there are none to list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "listing", rename_all = "snake_case")]
pub enum McpListing {
    /// A flag of the chat left every MCP server out; `flag` is the flag as typed.
    Off {
        /// The flag.
        flag: String,
    },
    /// The config file's servers, in the order of their names. Empty when the file lists none.
    Servers(Vec<McpCard>),
}

/// One loaded Agent Skill that can be invoked as `/<name> [text]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCommand {
    /// The skill's name (lowercase ASCII letters, digits and hyphens).
    pub name: String,
    /// The skill's short description.
    pub description: String,
}

/// One loaded Agent Skill row drawn by `/skills`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRow {
    /// The skill's name.
    pub name: String,
    /// Where the skill was discovered from (e.g. `.tongs/skills`, `~/.agents/skills`).
    pub source: String,
    /// The skill's description (cut to the terminal width when drawn).
    pub description: String,
    /// True when the skill's name matches a built-in slash command (which wins on `/<name>`).
    #[serde(default)]
    pub shadows_builtin: bool,
}

/// One discovered skill that exceeded the 64-skill system-block cap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlistedSkillRow {
    /// The skill's name.
    pub name: String,
    /// Where the skill was found.
    pub source: String,
}

/// One malformed skill skipped during discovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedSkillRow {
    /// The folder or skill name.
    pub name: String,
    /// Where it was found.
    pub source: String,
    /// Why it was skipped.
    pub reason: String,
}

/// One skill shadowed by an earlier discovery root with the same name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowedSkillRow {
    /// The skill's name.
    pub name: String,
    /// Where the shadowed copy was found.
    pub source: String,
    /// Where the winning copy came from.
    pub by: String,
}

/// What `/skills` lists: loaded, unlisted, skipped and shadowed skills, or why skills are off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillListing {
    /// Why skills are off (`--no-skills`, `skills: off`, `--no-tools`); `None` when skills are enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<String>,
    /// Loaded skills, sorted by name.
    #[serde(default)]
    pub loaded: Vec<SkillRow>,
    /// Valid skills beyond the 64-skill cap.
    #[serde(default)]
    pub unlisted: Vec<UnlistedSkillRow>,
    /// Malformed skills skipped during discovery.
    #[serde(default)]
    pub skipped: Vec<SkippedSkillRow>,
    /// Duplicate skills shadowed by an earlier root.
    #[serde(default)]
    pub shadowed: Vec<ShadowedSkillRow>,
}

/// Visual weight and visibility class of a lifecycle hook row in the transcript.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookRowKind {
    /// Quiet dim row (`· ...`) for added context/feedback; hidden when `show.notes` is off.
    #[default]
    Note,
    /// Normal-weight row (`· ...`) with the same weight as a tool row, for flow-changing hook actions
    /// (sending the model back at stop, blocking a prompt); never hidden by `show.notes`.
    Action,
    /// Wrapped error rows (`! ...`) for a failed hook; never hidden by `show.notes`.
    Failed,
}

/// One configured lifecycle hook row drawn by `/hooks`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRow {
    /// Hook name (e.g. `"guard"`).
    pub name: String,
    /// Event in plain words (e.g. `"before tools"`, `"at stop"`, `"at start"`).
    pub event: String,
    /// Optional matcher grammar for tool hooks (e.g. `"shell(git push *)"`, `"*"`), `None` for non-tool events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// Command argv joined for display (never includes `env` values), cut with an ellipsis when wide.
    pub command: String,
    /// True when this hook failed in the most recent run.
    #[serde(default)]
    pub failed_last_run: bool,
    /// True when this hook came from a trusted repository hooks file (marked `project` in `/hooks`).
    #[serde(default)]
    pub project: bool,
}

/// Untrusted repository hooks discovered on disk (shown with their full commands in `/hooks`, never loaded until
/// explicitly reviewed and trusted).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UntrustedProjectHooks {
    /// Relative path inside the work folder (e.g. `.tongs/hooks.json`).
    pub path: String,
    /// Short SHA-256 prefix identifying this exact file content (first 12 hex characters).
    pub short_hash: String,
    /// Untrusted hooks in file order (event, matcher, command).
    #[serde(default)]
    pub hooks: Vec<HookRow>,
}

/// What `/hooks` lists: configured hooks (with any `failed last run` mark), untrusted repository hooks, or why hooks
/// are off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookListing {
    /// Why hooks are off (`--no-hooks` or `hooks: off`); `None` when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<String>,
    /// Configured hooks in lifecycle-event and config order.
    #[serde(default)]
    pub hooks: Vec<HookRow>,
    /// Untrusted repository hooks discovered on disk (with their commands and short hash).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted_project: Option<UntrustedProjectHooks>,
}

/// What the editor the composer was lent to came back with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "edited", rename_all = "snake_case")]
pub enum Edited {
    /// The person saved this text, other than what the composer was given: the composer holds it, the caret at its end.
    /// When the composer changed meanwhile (a stopped turn gave its queued messages back) the text goes after what it
    /// holds now, on a line of its own, so nothing the composer had is lost.
    Text {
        /// The text.
        text: String,
    },
    /// The person saved the text as it was given: the composer is as it was.
    Unchanged,
    /// The composer keeps what it had, and the transcript says why in the refusal grammar.
    Kept {
        /// Why (`editor_failed`).
        reason: String,
        /// What the person can do about it.
        next_step: String,
    },
}

/// What the turn a compaction kept stands at: the last turn is kept whole, whether or not it has its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeptTurn {
    /// It ends in the model's answer: the conversation waits for the next message.
    Answered,
    /// It has no answer yet (the engine refused its request as too long, or the run was stopped): the next message goes
    /// on from it.
    Unfinished,
}

/// Whether the host's walk of the work folder reached the end of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cut {
    /// Every file the walk is to list was listed.
    Whole,
    /// A bound of the walk (its count of entries or its depth) stopped it: files exist that are not in the list.
    Cut,
}

/// The files of the work folder, as the host walked them, for the `@` mention.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileListing {
    /// The files' paths below the work folder, `/`-separated, in the order the host walked them. The UI sorts what it
    /// offers by its own rule; this order decides nothing but which files a cut keeps.
    pub files: Vec<String>,
    /// Whether a bound of the walk cut it short.
    pub cut: Cut,
    /// What the walk met and did not list: names that are not UTF-8, symbolic links (never followed), named pipes, sockets
    /// and devices, and each folder it could not read.
    pub left_out: u32,
}

/// One thing the core tells the UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum UiEvent {
    /// The session is open: the header names what serves it and where it works. When it opens in place of another,
    /// an edit of that one's turn in progress ends; its text stays in the composer as a plain draft.
    Opened {
        /// The served model (`qwen3.8-27b`).
        model: String,
        /// The engine, by its kind (`bloomery`, `llama-server`).
        engine: String,
        /// The work folder, as the person would type it.
        folder: String,
        /// What the opening picture says: the engine's state for a reopened session, nothing for a new one.
        held: Held,
    },
    /// The engines the config file names, for `/model` to list when there are several and for `/model NAME` to know. Sent once, before the first session opens; it draws nothing and an engine of the file is the same
    /// whatever session is open. Absent from a log made before the command existed.
    Engines {
        /// The engines of the config file, by name.
        engines: Vec<Engine>,
        /// The engine of the file this chat was started on (`--engine NAME`, or the file's `default`), which `/model`
        /// names beside the engine in use; none for a chat started with an address alone, which names no engine of the
        /// file. Absent from a log made before `/model` said it, and not written when none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chosen: Option<String>,
    },
    /// The permission mode now in force, which the status rule shows from now on: the host sends it when a session
    /// opens, and after each change it made ([`crate::Effect::CycleMode`], [`crate::Effect::SetMode`]). A chat with
    /// no tools never sends it, and the UI then shows no mode. Absent from a log made before modes existed.
    ModeIs {
        /// The mode in force.
        mode: ApprovalMode,
    },
    /// What the status rule says of the sandbox that holds the `shell` tool's commands to the work folder: the host sends
    /// it when a session opens. [`SandboxShown::Quiet`] (the state before it is sent) shows nothing; a machine that could
    /// not give the sandbox is shown by name beside the mode, on every row wide enough for the mode. Absent from a log
    /// made before the sandbox existed.
    SandboxIs {
        /// What to show.
        shown: SandboxShown,
    },
    /// The host did not change the mode, or changed one the person did not ask for: the UI says why in the refusal
    /// grammar and ends nothing (it refuses a switch, not a turn).
    ModeRefused {
        /// Why.
        reason: String,
        /// What the person can do about it.
        next_step: String,
    },
    /// The editor the composer was lent to ([`crate::Effect::OpenEditor`]) is done: the composer has its text back, as
    /// the editor left it or as it was, and a card that came up meanwhile counts its arming from now, as if it had
    /// just shown (the card's arming time): a key the person pressed leaving the editor is no decision. Without
    /// an editor out the event does nothing.
    Edited {
        /// What came of it.
        edited: Edited,
    },
    /// The MCP servers as they stand now, answering [`crate::Effect::ListMcp`]: the UI draws them in the transcript, as
    /// rows nothing else sees. Absent from a log made before the command existed.
    McpListed {
        /// What the command lists.
        listing: McpListing,
    },
    /// The todo list changed, or the host says how it stands ([`TodoChange`]).
    Todo {
        /// What happened.
        change: TodoChange,
    },
    /// A `/todo` change could not be made: the UI draws the reason and the next step as it draws every refusal of a
    /// command, and ends nothing.
    TodoRefused {
        /// What could not be done, by name.
        reason: String,
        /// What the person can do instead.
        next_step: String,
    },
    /// The notes files as they stand now, answering [`crate::Effect::ListMemory`]: the UI draws the lines in the
    /// transcript, as rows nothing else sees. Absent from a log made before the command existed.
    MemoryListed {
        /// What the command lists: each file's words and path, then its lines, one to a line of the text.
        text: String,
    },
    /// The loaded Agent Skills that may be invoked as `/<name> [text]`, told once before the chat opens. Draws nothing.
    Skills {
        /// The invocable skills.
        skills: Vec<SkillCommand>,
    },
    /// The Agent Skills catalog, answering [`crate::Effect::ListSkills`]: the UI draws loaded, unlisted, skipped and
    /// shadowed skills in the transcript, as rows nothing else sees.
    SkillsListed {
        /// What the command lists.
        listing: SkillListing,
    },
    /// The lifecycle hooks listing, answering [`crate::Effect::ListHooks`]: the UI draws configured hooks (name, event
    /// in words, matcher, command cut with an ellipsis, and any `failed last run` mark), or why hooks are off.
    HooksListed {
        /// What the command lists.
        listing: HookListing,
    },
    /// The speed figures as they stand now, answering [`crate::Effect::ListStats`]: the UI draws them in the transcript, as
    /// rows nothing else sees. Absent from a log made before the command existed.
    StatsListed {
        /// What the command lists.
        card: StatsCard,
    },
    /// What the person chose to see, told once before the chat opens and again when `/set` changes it: the UI draws the
    /// rows and parts it allows from now on. A log without this event replays with the defaults, which draw everything.
    ShowIs {
        /// What is shown.
        show: Show,
    },
    /// The settings in force, answering [`crate::Effect::ListConfig`]: the UI draws the lines in the transcript, as rows
    /// nothing else sees. Absent from a log made before the command existed.
    ConfigListed {
        /// What the command lists: a setting a line, with where it came from.
        text: String,
    },
    /// A choice `/set` made for this chat ([`crate::Effect::Set`]), after the [`UiEvent::ShowIs`] that carries it: the UI
    /// says it in one row. Absent from a log made before the command existed.
    SetDone {
        /// What was changed and that it holds for this chat only.
        text: String,
    },
    /// `/set` could not make the choice it was asked for: the UI draws the reason and the next step as it draws every
    /// refusal of a command. Absent from a log made before the command existed.
    SetRefused {
        /// What the line asked for that cannot be done, by name.
        reason: String,
        /// What the person can do instead.
        next_step: String,
    },
    /// The host's walk of the work folder ended, answering [`crate::Effect::ListFiles`]: the `@` mention offers these
    /// files. Without a walk out the event does nothing.
    FilesListed {
        /// The files.
        listing: FileListing,
    },
    /// The host's walk of the work folder failed, answering [`crate::Effect::ListFiles`]: the `@` row says why. Without
    /// a walk out the event does nothing.
    FilesFailed {
        /// Why, as the host says it; the UI neutralises it.
        reason: String,
    },
    /// The host began reading the prompts earlier chats of this project kept: until [`UiEvent::HistoryRead`] or
    /// [`UiEvent::HistoryFailed`] lands, an Up or a Ctrl-R that finds nothing to recall says they are being read. Sent
    /// once, with the read's ask. Absent from a log made before the read was a phase the screen shows.
    HistoryReading,
    /// The prompts earlier chats of this project kept, oldest first: they become the composer's older history (Up, Ctrl-R).
    /// Sent once. Absent from a log made before history was kept across chats.
    HistoryRead {
        /// The prompts, as they were sent.
        entries: Vec<String>,
    },
    /// The read of the earlier prompts failed: the composer's history stays this chat's alone. The `Note` that follows says
    /// why. Absent from a log made before the read was a phase the screen shows.
    HistoryFailed,
    /// The host has something to say that is not a turn's: a row in the refusal grammar, drawn beside whatever runs. It
    /// ends no turn and is neither journaled nor sent. Absent from a log made before the host said such things.
    Note {
        /// What happened (`history_not_saved`).
        reason: String,
        /// What the person can do about it.
        next_step: String,
    },
    /// The host tells the person a fact that is neither a turn's nor a refusal (the window the server declares, what a
    /// server could not tell): dim rows, wrapped whole, beside whatever runs. It ends no turn and is neither journaled nor
    /// sent. Absent from a log made before the host said such things.
    Info {
        /// What the person is told, as a sentence.
        text: String,
    },
    /// The saved sessions of this folder, newest first: the session list opens with them.
    SessionsListed {
        /// The sessions.
        sessions: Vec<SessionCard>,
        /// The sessions the list leaves out, which another folder or no recorded folder keeps from it. Absent from a
        /// log made before the list was this folder's, and not written when none is left out.
        #[serde(default, skip_serializing_if = "LeftOut::is_none")]
        left_out: LeftOut,
    },
    /// A turn begins: the request is on its way. An edit of an earlier turn's message in progress ends; its text stays
    /// in the composer as a plain draft.
    TurnStarted,
    /// A past turn is drawn again from the journal (a reopened transcript, the path a switch went to): its answer
    /// follows as deltas closed by `TurnEnded`, as a turn that runs sends them. Nothing starts, so an edit of an earlier
    /// turn's message in progress is still the person's when the turn is drawn.
    TurnRestored,
    /// More of the answer's text.
    TextDelta {
        /// The text, in any chunking.
        text: String,
    },
    /// More of the model's reasoning.
    ReasoningDelta {
        /// The text, in any chunking.
        text: String,
    },
    /// A tool call starts.
    ToolStarted {
        /// The call's id.
        id: u64,
        /// The tool's name.
        name: String,
        /// The shell command, for a shell call; the arguments, for a call of an MCP tool.
        command: Option<String>,
    },
    /// A `pre_tool` hook rewrote the open tool call `id`'s arguments before execution.
    ///
    /// Sent after [`UiEvent::ToolStarted`] and before [`UiEvent::ToolFinished`]: updates the shown target when
    /// `command` is `Some` and appends `· rewritten by hook <hook>` to the tool row.
    ToolRewritten {
        /// The call's id (matching the open [`UiEvent::ToolStarted`]).
        id: u64,
        /// Name of the `pre_tool` hook that rewrote the arguments.
        hook: String,
        /// Optional replacement target string when updated after start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    /// A `post_tool` hook filtered the open tool call `id`'s output to a shorter-or-equal text.
    ///
    /// Sent immediately before [`UiEvent::ToolFinished`] for the same `id`: the tool row shows
    /// `· filtered by <hook>` and `/inspect` records `filtered by hook <hook>: <orig> → <filt> bytes`.
    ToolFiltered {
        /// The call's id (matching the open [`UiEvent::ToolStarted`]).
        id: u64,
        /// Filter summary (hook name and byte counts).
        filter: ToolFilter,
    },
    /// A tool call ends.
    ToolFinished {
        /// The call's id.
        id: u64,
        /// How it ended.
        outcome: ToolOutcome,
        /// How long it ran, when the core measured it; the UI's own clock (80 ms ticks) is used otherwise and shows no
        /// time under a second.
        took_ms: Option<u64>,
        /// The images the call returned, in order: what its row says of them. Never their bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<UiImage>,
        /// Why a call that failed failed, in one line: the transcript draws it dim under the row. Absent from a log made
        /// before the row had one, and not written when there is none.
        #[serde(default, skip_serializing_if = "Reason::is_unsaid")]
        reason: Reason,
        /// Applied diff of a Done-ok write or edit (`+a −r` and unified hunks), drawn under the call's row. Absent from
        /// logs written before edits left their change in the transcript, and not written when there is none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change: Option<String>,
        /// Which part of a file a Done-ok `read` returned (actual line range or whole-file line count). Absent from
        /// logs written before read rows showed ranges, and not written when none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read: Option<ReadSpan>,
    },
    /// A command the person ran with `!` ended (or, restored from a journal, ran in the past): the transcript gets its
    /// rows. A live one is followed by `TurnEnded { stop: Done }`; a restored one stands alone.
    ShellRan {
        /// The command line, without the `!`.
        command: String,
        /// How it ended.
        end: ShellEnd,
        /// What it wrote, as the model reads it (bounded by the core); empty when it wrote nothing.
        output: String,
    },
    /// The chat moved the session onto engine `name` of the config file (`/model NAME`): the model and engine in the
    /// status and in `/model` are these from now on, and the transcript says so in one row. A live one is followed by
    /// `TurnEnded { stop: Done }`, which ends the phase of the switch; a switch that failed is a refusal row instead and
    /// leaves the engine in use as it was.
    EngineSwitched {
        /// The engine's name in the config file.
        name: String,
        /// The served model (`qwen3.8-27b`).
        model: String,
        /// The engine, by its kind (`bloomery`, `llama-server`).
        engine: String,
    },
    /// A tool call needs a person's decision.
    ApprovalRequested {
        /// The call's id; the decision names it.
        id: u64,
        /// The tool's name.
        tool: String,
        /// What it would do.
        ask: Ask,
        /// What an "always" answer would cover, in words (the core's always key: the exact command, the tool and a
        /// folder); `None` when the call offers no "always".
        always: Option<String>,
        /// Why the call asks whatever the mode and the rules say, in words (`protected: .git`): the card's first row, so
        /// the reason is read, not guessed from a colour. `None` for a call that asks by the ordinary order (and then
        /// left out of a logged event, so a log written before the field read the same).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guard: Option<String>,
    },
    /// The turn is waiting for something. `since` is when the wait began.
    Wait {
        /// What for.
        kind: WaitKind,
        /// When it began, on the UI's clock.
        since: Mono,
    },
    /// The wait is over (the first token came, the engine finished re-reading). Any output of the model ends a wait
    /// for the first token, the engine or a retry by itself; this says so when there is no output to send yet.
    WaitEnded,
    /// The core refused to do something; the UI says why and what to do next.
    Refusal {
        /// Why (`context_full`, `locked`).
        reason: String,
        /// What the person can do about it.
        next_step: String,
    },
    /// What one request of the turn reused and re-read. A turn with tool calls makes several requests; each may
    /// report, and the meter after the answer shows the last one's counts and how many requests there were. Without
    /// counts no meter is drawn; without a verdict the meter shows the counts and no verdict word.
    Usage {
        /// Tokens the engine reused; `None` when the engine reported no counts.
        reused: Option<Tokens>,
        /// Tokens the engine re-read; `None` when the engine reported no counts.
        reread: Option<Tokens>,
        /// How that compares with the floor; `None` when there is no floor to compare with.
        verdict: Option<UiVerdict>,
    },
    /// What the requests of the turn measured of the engine, in total: the decode rate, the prompt rate and the wait for
    /// the first token, each absent when it was not measured. Sent once before the turn ends, after the last
    /// [`UiEvent::Usage`]; the status rule says it beside `done in`. Absent from a log made before speed was shown.
    Speed {
        /// The figures.
        figures: Figures,
    },
    /// What the first request after a move re-read, as the engine counted it (`prompt − cached`), beside the bound the
    /// screen quoted for the move. Sent once a move, after that request's [`UiEvent::Usage`], and only when that request
    /// came with counts: never derived, never for a request cancelled before its counts. The row goes under the turn's
    /// meter, whose counts are the last request's.
    MoveRead {
        /// The move.
        what: MoveKind,
        /// Tokens the request re-read.
        reread: Tokens,
        /// The bound the screen quoted for the move (`up to 874`; zero is "warm"); `None` when it quoted none, and
        /// the row says nothing of one.
        quoted: Option<Tokens>,
    },
    /// How much of the context window the last request filled, for the status line: its prompt as the engine counted
    /// it, never an estimate.
    Context {
        /// The last request's prompt tokens, as the engine reported them.
        used: Tokens,
        /// The window, when the engine's config entry names it.
        window: Option<Tokens>,
        /// The images the next request carries that no request has counted yet (a tool returned them after the last
        /// reported prompt): the figure above does not hold their tokens, and only the engine's next report will. Zero
        /// when none.
        #[serde(default, skip_serializing_if = "is_zero")]
        images: u32,
    },
    /// No request on the path on screen has reported a count (a branch just reached holds none, an engine reports none):
    /// the status line shows no context and no warmth, where it showed those of a path that is no longer on screen.
    ContextUnknown,
    /// The conversation was compacted (`/compact`, or the automatic one): the turns before the kept one now stand as a
    /// summary. The transcript keeps every row it had and draws one rule here. The status line is the host's to clear
    /// (it sends [`UiEvent::ContextUnknown`], the one way the figures of a history that is no longer sent go).
    Compacted {
        /// The turns the summary covers.
        turns: u32,
        /// The summary's tokens, as the engine counted the answer; `None` when it reported none.
        summary: Option<Tokens>,
        /// The prompt the summary request read, as the engine counted it; `None` when it reported none.
        read: Option<Tokens>,
        /// Whether the turn the compaction kept has its answer.
        kept: KeptTurn,
    },
    /// The conversation forked from an earlier turn.
    Forked {
        /// The turn the new branch starts after.
        from_turn: u32,
        /// Tokens of the shared prefix the engine kept warm, at least (the mirror of a price's bound: it may have kept
        /// more, so the count, written plain, never claims more than was kept); `None` when the core has no reuse fact.
        kept_tokens: Option<Tokens>,
    },
    /// The tree changed.
    TreeChanged {
        /// The tree now.
        tree: TreeSnapshot,
    },
    /// A session was opened again.
    Resumed {
        /// How many turns it holds.
        turns: u32,
        /// Tokens the engine keeps of the session, at least (the floor the reuse fact guarantees; zero where it backs
        /// none). With `will_reread` it is the card's word ([`Price::held`]); `None` when unknown.
        warm: Option<Tokens>,
        /// Tokens the engine will have to re-read before it answers, at most; `None` when unknown.
        will_reread: Option<Tokens>,
        /// The same in seconds, once the engine's rate is known.
        seconds: Option<u32>,
    },
    /// The turn is over: the run that answers one message, however many requests and tool calls it made. A message
    /// the person queued while it ran is sent now (the UI returns its `Submit`).
    TurnEnded {
        /// Why: complete, or cancelled or cut with a partial answer.
        stop: Stop,
    },
    /// The session's title, when the core names it (a new session's first prompt, a resumed session's title): the
    /// status line shows it after the model and the context.
    SessionTitled {
        /// The title.
        title: String,
    },
    /// A message of the person's, restored into the transcript (a resumed session) without starting a turn. A
    /// restore sends each answer after it as a `TurnRestored` and deltas closed by `TurnEnded { stop: Done }`.
    UserMessage {
        /// The message.
        text: String,
    },
    /// A note tongs wrote to the journal for the model to read (where the work folder is, that nobody is at the
    /// terminal, that the run's turns are used up): one dim row in the transcript, which a person reads as what the
    /// model was told, never as a turn. A live one comes before the answer it was written for; a restored one stands
    /// where the journal holds it. Absent from a log made before notes existed.
    Noted {
        /// What the note says, without the opening words every note starts with ("Context from tongs, not from the user: "); the
        /// row cuts it to the screen's width.
        text: String,
    },
    /// One line of what the stop check opened and what it showed (`checked: index.html opened in Chrome 160 headless: no
    /// errors, 240 frames in 4 s`, `failing: …`, `not checked: …`): drawn as a note, but wrapped onto up to three rows,
    /// so that the cut never takes the verdict at its end. The journal's `check` note holds the model's own words: since
    /// 2026-12-13 a reopened session draws it as these rows, one a line of the note (before, as one [`UiEvent::Noted`]
    /// cut to the width).
    Checked {
        /// The line, with the word that says what it is at its start.
        line: String,
    },
    /// A lifecycle hook acted (added context, sent the model back, blocked a prompt) or failed:
    /// - [`HookRowKind::Note`] draws one quiet dim row (`· <line>`) and obeys `show.notes`.
    /// - [`HookRowKind::Action`] draws normal-weight wrapped rows (`· <line>`), same weight as a tool row, never
    ///   hidden by `show.notes` (e.g. a `stop` hook sending the model back).
    /// - [`HookRowKind::Failed`] draws visible wrapped error rows (`! <line>`), never hidden by `show.notes`.
    ///
    /// Silent passes and hook-denied tool calls (shown on the tool row alone) never emit this event.
    Hooked {
        /// Human-readable summary of what the hook did (no internal `snake_case` event names, error-kind identifiers,
        /// or raw milliseconds).
        line: String,
        /// Visual weight and visibility class of the row.
        #[serde(default)]
        kind: HookRowKind,
    },
    /// The colour scheme chosen by `--theme` or the config file (`forge` when omitted).
    SchemeIs {
        /// The scheme.
        scheme: Scheme,
    },
    /// Workspace metadata read once at chat start without spawning subprocesses: current git branch (from `.git/HEAD`)
    /// and loaded project instructions file name (`AGENTS.md` / `CLAUDE.md`).
    WorkspaceInfo {
        /// Current git branch or short detached HEAD SHA, when inside a git repository.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_branch: Option<String>,
        /// Name of the loaded project file, when present.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_file: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A price with the given counts, 3 s to read again.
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
            // Nothing to read again is warm whatever is kept, and a count that says less changes nothing.
            (Some(0), None, Cost::Warm(Tail::Nothing)),
            (Some(0), Some(0), Cost::Warm(Tail::Nothing)),
            (Some(0), Some(9_000), Cost::Warm(Tail::Nothing)),
            // A tail to read with nothing kept, or less kept than read, is cold.
            (Some(5_000), None, cold(5_000)),
            (Some(5_000), Some(0), cold(5_000)),
            (Some(5_000), Some(4_999), cold(5_000)),
            // As much kept as may be read again is warm, and the tail is still said.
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
