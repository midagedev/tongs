//! The view-model contract: everything the core tells the UI, in the UI's own types.
//!
//! `tongs-core`'s events are mapped onto [`UiEvent`] by the CLI (a later round); this crate depends on nothing of the
//! core, so the UI can be tested, replayed and reused (the desktop app, a recorded demo) without an engine. Every type
//! here serialises, because a recorded log of [`crate::Msg`] is how the UI is tested and demonstrated.

use serde::{Deserialize, Serialize};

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

/// What a wait is for. The status line words it (`waiting: <what> (<elapsed>)`).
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
    /// A person's decision on a tool call.
    Approval {
        /// What is to be approved, in a few words (`shell cargo test`).
        what: String,
    },
    /// A tool is running.
    Tool {
        /// The tool's name.
        name: String,
    },
    /// A request failed and is being tried again.
    Retry {
        /// The attempt about to be made, counted from 2.
        attempt: u32,
    },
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
    /// There is no floor to compare with.
    NoFloor,
    /// The engine reported no counts.
    NotReported,
}

/// What it costs to move to a node: tokens the engine would re-read, and seconds once the engine's rate is a fact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    /// Tokens to re-read; zero where the engine still holds the state.
    pub reread: Tokens,
    /// The same in seconds; `None` until the engine's rate is known.
    pub seconds: Option<u32>,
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
    /// What switching to this node costs.
    pub price: Price,
}

/// The conversation tree as the core sees it now. Parents come before their children.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeSnapshot {
    /// The nodes.
    pub nodes: Vec<TreeNode>,
    /// The node the conversation is at.
    pub active: NodeId,
}

/// One thing the core tells the UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum UiEvent {
    /// A turn begins: the request is on its way.
    TurnStarted,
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
        /// The shell command, for a shell call.
        command: Option<String>,
    },
    /// A tool call ends.
    ToolFinished {
        /// The call's id.
        id: u64,
        /// The exit code of a shell command; `None` for a tool without one.
        exit: Option<i32>,
    },
    /// A tool call needs a person's decision.
    ApprovalRequested {
        /// The call's id; the decision names it.
        id: u64,
        /// The tool's name.
        tool: String,
        /// What it would do (the command, the path).
        summary: String,
    },
    /// The turn is waiting for something. `since` is when the wait began.
    Wait {
        /// What for.
        kind: WaitKind,
        /// When it began, on the UI's clock.
        since: Mono,
    },
    /// The core refused to do something; the UI says why and what to do next.
    Refusal {
        /// Why (`context_full`, `locked`).
        reason: String,
        /// What the person can do about it.
        next_step: String,
    },
    /// What a turn's request reused and re-read.
    Usage {
        /// Tokens the engine reused.
        reused: Tokens,
        /// Tokens the engine re-read.
        reread: Tokens,
        /// How that compares with the floor.
        verdict: UiVerdict,
    },
    /// The conversation forked from an earlier turn.
    Forked {
        /// The turn the new branch starts after.
        from_turn: u32,
        /// Tokens of the shared prefix the engine kept warm.
        kept_tokens: Tokens,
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
        /// Tokens the engine still holds warm; zero when cold.
        warm: Tokens,
        /// Tokens the engine will have to re-read before it answers.
        will_reread: Tokens,
        /// The same in seconds, once the engine's rate is known.
        seconds: Option<u32>,
    },
    /// The turn is over (the answer is complete, or the turn stopped).
    TurnEnded,
}
