//! Entries (design §3.1): the lines of a journal, format v1.
//!
//! Every line is one JSON object, `{"v":1,"id":…,"parent":…,"at":…,"kind":…,<the kind's fields>}`, written with
//! the keys in that order and the kind's fields in their declared order; [`Entry::write_line`] writes it and
//! [`Entry::from_line`] reads it back strictly (an unknown version, kind or field is a named [`FormatError`], never a
//! guess). The golden lines in `tests/entry_format.rs` are the frozen form of every kind.
//!
//! A kind has a class ([`Class`]): **path** entries make paths and render as messages; **off-path** entries hang off
//! the last path entry of their request; **side** entries hang off the active head's entry when written. Off-path and
//! side entries never render and no branch reaches one.
//!
//! | kind | class | type |
//! |---|---|---|
//! | `header` | path | [`HeaderEntry`] |
//! | `user` | path | [`UserEntry`] |
//! | `assistant` | path | [`AssistantEntry`] |
//! | `tool` | path | [`ToolEntry`] |
//! | `partial` | off-path | [`PartialEntry`] |
//! | `refused` | off-path | [`RefusedEntry`] |
//! | `head` | side | [`HeadEntry`] |
//! | `started` | side | [`StartedEntry`] |
//! | `fact` | side | [`FactEntry`] |
//! | `policy` | side | [`PolicyEntry`] |
//!
//! `job`, `item` and `cache` (design §3.1, marked M3) are reserved: this build refuses them by name
//! ([`FormatError::ReservedKind`]) until the milestone that writes them defines their fields.

mod folder;
mod line;
mod names;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::digest::PrefixDigest;
use crate::engine::{Answer, CallId, EngineId, ServerError, ToolName};
use crate::ids::EntryId;
use crate::outcome::{Usage, Verdict};
use crate::tools::ApprovalMode;
use crate::units::{Millis, UnixMillis};
use crate::wire::{RenderSettings, RequestFields, ToolSpecs, WireProfile};

pub use folder::{Folder, Standing};
pub use line::{FORMAT_VERSION, FormatError};
pub use names::{EnvName, ErrorName, FolderPath, HeadName, NameError};

/// One journal entry: its identity, its place in the tree and what it holds. An entry never changes once written
/// (design §3.3); a correction is a new entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The entry's id, unique in its session.
    pub id: EntryId,
    /// The entry it hangs off; `None` only for a session's first entry, its root `header`.
    pub parent: Option<EntryId>,
    /// When it was written, from the clock seat.
    pub at: UnixMillis,
    /// What it holds; its variant is its kind.
    pub body: EntryBody,
}

impl Entry {
    /// The entry's kind.
    #[must_use]
    pub fn kind(&self) -> Kind {
        self.body.kind()
    }
}

/// What an entry holds, one variant a kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum EntryBody {
    /// A `header`: what the template renders first, and why a series starts here.
    Header(HeaderEntry),
    /// A `user` message.
    User(UserEntry),
    /// An `assistant` answer and the request that produced it.
    Assistant(AssistantEntry),
    /// A `tool` result for one call.
    Tool(ToolEntry),
    /// A `partial` answer: cancelled or cut.
    Partial(PartialEntry),
    /// A `refused` answer: one tongs could not use.
    Refused(RefusedEntry),
    /// A `head` move.
    Head(HeadEntry),
    /// A `started` mark: an effectful call is about to run.
    Started(StartedEntry),
    /// A `fact` the session used.
    Fact(FactEntry),
    /// A `policy` record.
    Policy(PolicyEntry),
}

impl EntryBody {
    /// The kind this body is.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::Header(_) => Kind::Header,
            Self::User(_) => Kind::User,
            Self::Assistant(_) => Kind::Assistant,
            Self::Tool(_) => Kind::Tool,
            Self::Partial(_) => Kind::Partial,
            Self::Refused(_) => Kind::Refused,
            Self::Head(_) => Kind::Head,
            Self::Started(_) => Kind::Started,
            Self::Fact(_) => Kind::Fact,
            Self::Policy(_) => Kind::Policy,
        }
    }
}

/// An entry's kind, as the line's `kind` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// `header`
    Header,
    /// `user`
    User,
    /// `assistant`
    Assistant,
    /// `tool`
    Tool,
    /// `partial`
    Partial,
    /// `refused`
    Refused,
    /// `head`
    Head,
    /// `started`
    Started,
    /// `fact`
    Fact,
    /// `policy`
    Policy,
}

/// The kinds design §3.1 names for a later milestone, refused by name until it defines them.
pub const RESERVED_KINDS: &[&str] = &["job", "item", "cache"];

impl Kind {
    /// Every kind, in the table's order.
    pub const ALL: [Self; 10] = [
        Self::Header,
        Self::User,
        Self::Assistant,
        Self::Tool,
        Self::Partial,
        Self::Refused,
        Self::Head,
        Self::Started,
        Self::Fact,
        Self::Policy,
    ];

    /// The name the line's `kind` field carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
            Self::Partial => "partial",
            Self::Refused => "refused",
            Self::Head => "head",
            Self::Started => "started",
            Self::Fact => "fact",
            Self::Policy => "policy",
        }
    }

    /// The kind a line's `kind` names, if this build reads it.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    /// Whether the kind makes paths, hangs off a request, or hangs off the active head.
    #[must_use]
    pub const fn class(self) -> Class {
        match self {
            Self::Header | Self::User | Self::Assistant | Self::Tool => Class::Path,
            Self::Partial | Self::Refused => Class::OffPath,
            Self::Head | Self::Started | Self::Fact | Self::Policy => Class::Side,
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where an entry sits in the tree (design §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    /// Makes paths and renders: `header`, `user`, `assistant`, `tool`.
    Path,
    /// Hangs off the last path entry of its request and never renders: `partial`, `refused`.
    OffPath,
    /// Hangs off the active head's entry when written and never renders: `head`, `started`, `fact`, `policy`.
    Side,
}

/// A `header`: the system text, tool specs and render settings as the bytes sent, the wire profile, and why a series
/// starts here. The session's first entry is one (`why: start`), which also records the work folder; every later one is
/// a break.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderEntry {
    /// The system text; an empty one sends no system message.
    pub system: String,
    /// The tool specs sent in `tools`, when the session has tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<ToolSpecs>,
    /// The render settings sent in `chat_template_kwargs`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<RenderSettings>,
    /// The wire version and reasoning rule of this series.
    pub wire: WireProfile,
    /// Why the series starts here.
    pub why: Why,
    /// The work folder the session was started in. Only the session's first header (the root, `why: start`) holds
    /// one: it is written once, with the session, and a later header leaves the field out. A journal written before
    /// the field existed has none and reads as [`Folder::Unrecorded`]; a journal that holds a folder on a header with a
    /// parent does not read ([`FormatError::Malformed`]).
    #[serde(default, deserialize_with = "folder::wire::deserialize")]
    pub folder: Folder,
}

/// A header is written by hand, not derived, so that the folder has one way to the wire and no attribute pair has to
/// agree with the reader: an unrecorded folder is a field left out, and `null`, which the reader refuses, is never
/// written. The fields are in the order of the line (R23), and an absent optional one is skipped. The pattern names
/// every field, so a field added to the header is a compile error here and not a field that is never written.
impl Serialize for HeaderEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            system,
            tools,
            settings,
            wire,
            why,
            folder,
        } = self;
        let folder = folder.recorded();
        let written = 3
            + usize::from(tools.is_some())
            + usize::from(settings.is_some())
            + usize::from(folder.is_some());
        let mut out = serializer.serialize_struct("HeaderEntry", written)?;
        out.serialize_field("system", system)?;
        field_or_skip(&mut out, "tools", tools.as_ref())?;
        field_or_skip(&mut out, "settings", settings.as_ref())?;
        out.serialize_field("wire", wire)?;
        out.serialize_field("why", why)?;
        field_or_skip(&mut out, "folder", folder)?;
        out.end()
    }
}

/// `value` as the field `key`, or no field when there is none.
fn field_or_skip<S: SerializeStruct, T: Serialize>(
    out: &mut S,
    key: &'static str,
    value: Option<&T>,
) -> Result<(), S::Error> {
    match value {
        Some(value) => out.serialize_field(key, value),
        None => out.skip_field(key),
    }
}

/// Why a `header` starts a series (design §2: a break is always a header naming its `why`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Why {
    /// The session's first header.
    Start,
    /// A compaction: history before the kept tail is left out and the summary sent instead (design §8).
    Compaction(Compaction),
    /// The tool list changed.
    Tools,
    /// The system text changed.
    System,
    /// The render settings changed.
    Settings,
    /// The wire profile changed: another wire version or reasoning rule.
    Wire,
}

/// What a compaction header holds (design §8): the summary sent in place of the left-out history, where the kept
/// tail starts, the instruction that asked for the summary and that request's usage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compaction {
    /// The summary, sent as a user message before the kept tail.
    pub summary: String,
    /// The first entry of the kept tail: a path entry before this header.
    pub tail_start: EntryId,
    /// The instruction the summary request sent, so that request can be rebuilt.
    pub instruction: String,
    /// The summary request's counts.
    pub usage: Usage,
}

/// A `user` entry: one text and where it came from. A prompt of several parts is several entries; consecutive user
/// entries render as one message (design §3.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserEntry {
    /// The text.
    pub text: String,
    /// Who put it there.
    pub origin: Origin,
}

/// Where a user entry's text came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The person typed it.
    Typed,
    /// An attachment the host added.
    Attachment,
    /// A context note tongs added (a grant, a repeat warning).
    Note,
}

/// The request an answer came from: its digest and message count, the engine that answered it, and its own fields.
/// With the header and the projection this rebuilds the request (design §3.3, guarantee 3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    /// The request's prefix digest (design §3.2).
    pub digest: PrefixDigest,
    /// How many messages the request sent, the system message included: the length at which a later request's chain
    /// is compared with `digest`.
    pub messages: u32,
    /// What answered it.
    pub engine: EngineId,
    /// The request's own fields.
    pub fields: RequestFields,
}

/// An `assistant` entry: the answer, the request that produced it, its counts and its verdict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantEntry {
    /// The answer as the server sent it.
    pub answer: Answer,
    /// The request it answers.
    pub request: Sent,
    /// The counts the response reported.
    pub usage: Usage,
    /// The floor beside what the engine reported (the verdict carries the floor).
    pub verdict: Verdict,
}

/// A `tool` entry: the result for one call. Every call on a path has exactly one, after it and before the next user
/// or assistant entry (design §3.3, guarantee 1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEntry {
    /// The call this answers, as the server named it.
    pub call: CallId,
    /// What became of the call.
    pub result: ToolResult,
}

/// What became of one call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolResult {
    /// It ran and returned.
    Output {
        /// What the model reads.
        text: String,
        /// The exit status, for a tool that has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<i32>,
    },
    /// It failed with a named error (`unknown_tool`, `bad_arguments`, `outside_work_folder`, …).
    Error {
        /// The error's name.
        name: ErrorName,
        /// What went wrong, for the model.
        message: String,
    },
    /// The approval hook refused it.
    Rejected {
        /// The reason given, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// The run's token fired while it ran or before it started.
    Cancelled,
    /// It never ran: a later call of a stopped turn, or a call with no `started` mark found by a repair.
    NotRun,
    /// A repair found its `started` mark and no result: it started, and its effect is unknown.
    Interrupted,
}

/// A `partial` entry: what arrived of an answer that did not finish, and why it ended (design §6.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialEntry {
    /// The request it answers.
    pub request: Sent,
    /// What arrived.
    pub answer: Answer,
    /// Why it ended.
    pub ended: Ended,
}

/// Why a partial answer ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Ended {
    /// The run's token fired.
    Cancelled,
    /// The body ended with neither a finish nor `[DONE]`.
    Cut,
    /// An `error` event came after the stream began.
    StreamError {
        /// The engine's error, as sent.
        error: ServerError,
    },
    /// Bytes that are not the protocol.
    Malformed {
        /// What was wrong.
        what: String,
    },
    /// No first token within the limit.
    FirstTokenTimeout {
        /// How long tongs waited.
        waited: Millis,
    },
}

/// A `refused` entry: an answer tongs could not use (an unreadable call), with the engine's error as sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusedEntry {
    /// The request it answers.
    pub request: Sent,
    /// What arrived before the error.
    pub answer: Answer,
    /// The engine's error, as sent.
    pub error: ServerError,
}

/// A `head` entry: sets the named head to a path entry and makes it active (design §3.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadEntry {
    /// The head.
    pub name: HeadName,
    /// The path entry it now names.
    pub to: EntryId,
}

/// A `started` entry: the call `call` of the assistant entry `entry` is about to run and has an effect (design §6.2,
/// D13). A repair that finds it with no `tool` entry answers the call `interrupted`. Call ids repeat across turns, so
/// the pair, never the call id alone, names the call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartedEntry {
    /// The assistant entry that holds the call.
    pub entry: EntryId,
    /// The call.
    pub call: CallId,
}

/// A `fact` entry: a copy of an engine fact the session used, with its source (design §4.2). Written from M1, which
/// gives each capability's value its type; until then the value is the fact's JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactEntry {
    /// The engine the fact is about.
    pub engine: EngineId,
    /// Which capability.
    pub capability: Capability,
    /// The capability's value.
    pub value: serde_json::Value,
    /// Where the value came from.
    pub source: FactSource,
}

/// A capability of design §4.2's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// The context size in tokens.
    Ctx,
    /// Slots: count, sharing, turns.
    Slots,
    /// Native tool calls.
    Tools,
    /// The JSON-schema subset served.
    Schema,
    /// Enum scores.
    Scores,
    /// The reuse model.
    Reuse,
    /// How an answer sent back renders.
    Echo,
    /// Whether tongs is the only client.
    Tenancy,
    /// Named states.
    Named,
    /// State files.
    Files,
    /// The cache budget.
    Budget,
    /// Rendering a prompt without running it.
    RenderProbe,
}

/// Where a fact came from (design §4.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FactSource {
    /// The server declared it at this route.
    Declared {
        /// The route, as requested (`/props`, `/cache`).
        route: String,
    },
    /// `tongs probe` measured it.
    Probed {
        /// How many requests the probe sent.
        requests: u32,
        /// The server version it was measured under; another version is probed again.
        server_version: String,
    },
    /// The host configured it.
    Configured,
    /// No source: the default.
    Default,
}

/// A `policy` entry: the approval policy at session start, or a granted "always" (design §7.3, §7.5). Written from
/// M2a.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyEntry {
    /// What is recorded.
    pub event: PolicyEvent,
}

/// One policy record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PolicyEvent {
    /// The policy a session starts under.
    Start {
        /// Which approver answers.
        approver: ApproverKind,
        /// The names, never the values, of the variables `shell` gets.
        env: Vec<EnvName>,
    },
    /// A granted "always", by the key it covers.
    Always {
        /// The tool.
        tool: ToolName,
        /// What the grant covers (`Plan::always_key`): an exact command, a root or a host.
        key: String,
    },
    /// The approval mode the session's calls run under, written when it differs from the last one recorded: the
    /// mode a reopened session is left in (design §7.3).
    Mode {
        /// The mode.
        mode: ApprovalMode,
    },
}

/// Which approver a session starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApproverKind {
    /// The default: `Read` inside a granted root is allowed, every other effect asks.
    Ask,
    /// Every call is allowed (the [`crate::tools::AllowAll`] approver). The chat's `--allow-all` is not this: it only permits
    /// choosing mode `all`.
    AllowAll,
    /// The host's own approver.
    Host,
}
