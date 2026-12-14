//! The wire function (design §3.4, §4.1): the bytes a request sends, written by this module and nowhere else.
//!
//! - [`WireProfile`]: the wire version and the reasoning rule; both are frozen for a series, and a change of either is
//!   a `wire` break.
//! - [`WireHeader`]: what a template renders before the first message (`"tools":[…]` then
//!   `,"chat_template_kwargs":{…}`, each only when set), made from a header entry's [`ToolSpecs`] and
//!   [`RenderSettings`], which keep the bytes the host gave.
//! - [`WireMessage`]: one message, compact JSON with its keys in a fixed order: `role`; `content` (`null` for an
//!   assistant turn of calls with no text); `reasoning_content` when non-empty and the rule sends it; `tool_calls` when
//!   non-empty (`id`, `type`, `function` {`name`, `arguments`}); `tool_call_id`. Strings are escaped by one rule
//!   ([`write_json_str`]): `"` and `\` and the control characters, nothing else, so a byte change is always a rule
//!   change and never a dependency's. Only a user message carries an image (a `UserPart`): its `content` is then an
//!   array, the texts between two images joined by a blank line into one `{"type":"text","text":…}` part and each
//!   image one `{"type":"image_url","image_url":{"url":"data:<media>;base64,…"}}` part, with no `detail`; a user
//!   message of texts only is the string it always was.
//! - [`ChatRequest`]: a header, the messages and the per-request [`RequestFields`], with the [`PrefixDigest`] of
//!   exactly the header and message bytes its [`ChatRequest::body`] writes. The body is built by concatenation: the
//!   messages are shared, reference-counted byte strings, and building a request copies none of them.
//!
//! A change to any byte this module writes bumps [`WireVersion`] and adds a [`PREFIX_MOVES`] entry in the same change
//! (R22, design §15.2).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::digest::PrefixDigest;
use crate::engine::{Answer, CallId, ModelName, ToolName};
use crate::entry::ToolResult;
use crate::image::SentImage;
use crate::units::Tokens;

/// The version of the wire function: which bytes a message, a header and a body are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireVersion(u32);

impl WireVersion {
    /// The first wire, frozen at M0.
    pub const V1: Self = Self(1);
    /// The version this build writes and the only one it renders.
    pub const CURRENT: Self = Self::V1;

    /// Wraps a version number read from a journal; whether this build renders it is the projection's question.
    #[must_use]
    pub const fn new(version: u32) -> Self {
        Self(version)
    }

    /// The version as a number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for WireVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

/// One deliberate move of the wire bytes: the version it introduced and why (design §15.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefixMove {
    /// The wire version the move introduced.
    pub version: WireVersion,
    /// Why the bytes moved.
    pub reason: &'static str,
}

/// Every wire version, oldest first, with its reason. The last entry's version is [`WireVersion::CURRENT`].
pub const PREFIX_MOVES: &[PrefixMove] = &[PrefixMove {
    version: WireVersion::V1,
    reason: "the first wire: message keys role, content, reasoning_content, tool_calls, tool_call_id; consecutive user \
             renders joined by a blank line; a user run that holds an image is an array of text and image_url parts \
             (a tool message never holds one, an addition that moves no byte of a text-only request)",
}];

/// What happens to an assistant turn's reasoning on the way back to the engine (design §3.4, D11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningRule {
    /// `reasoning_content` carries what the server sent; the template decides what it renders.
    #[default]
    Send,
    /// No `reasoning_content` is sent: for a server that refuses the field.
    Drop,
}

impl ReasoningRule {
    /// The rule a word names: `send` or `drop`, the words a header and a config file spell it with.
    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        match word {
            "send" => Some(Self::Send),
            "drop" => Some(Self::Drop),
            _ => None,
        }
    }

    /// The word the rule is spelled with.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Drop => "drop",
        }
    }
}

/// How much a model is asked to reason before it answers: the words of the OpenAI field `reasoning_effort`, which the
/// request carries as `reasoning_effort` when a host asked for one (design §3.4). It is a request field, never part of
/// the prefix digest, so a session may change it between requests, and the `assistant` entry of each request records
/// the one it was sent with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReasoningEffort {
    /// `low`.
    #[serde(rename = "low")]
    Low,
    /// `medium`.
    #[serde(rename = "medium")]
    Medium,
    /// `high`.
    #[serde(rename = "high")]
    High,
    /// `xhigh`.
    #[serde(rename = "xhigh")]
    Xhigh,
    /// `max`.
    #[serde(rename = "max")]
    Max,
}

impl ReasoningEffort {
    /// Every level, lowest first.
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::Xhigh, Self::Max];

    /// The level a word names: `low`, `medium`, `high`, `xhigh` or `max`.
    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.word() == word)
    }

    /// The word the level is spelled with, in a config file and on the wire.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// The other way a host switches a model's thinking off through a request field: `thinking`, which an endpoint declared to
/// take it reads as `{"type":"disabled"}` (design §3.4). A request field like [`ReasoningEffort`]:
/// in no digest, recorded by the `assistant` entry of each request that carried it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Thinking {
    /// `{"type":"disabled"}`.
    #[serde(rename = "disabled")]
    Disabled,
}

/// How many tokens of thinking a request allows before the server closes the thought and answers: the request field
/// `reasoning_budget`, for a server a host knows takes it (design §3.4). A request field like [`ReasoningEffort`]: in no
/// digest, recorded by the `assistant` entry of each request that carried it, so a session opened again goes on with
/// the budget its last request was sent with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReasoningBudget {
    /// `-1`: no cap. It is written out and never left out, so a cap that was lifted and a cap that was never set are not
    /// the same request.
    Unbounded,
    /// At most this many tokens of thinking; the server closes the thought when they are spent.
    Tokens(u32),
}

impl ReasoningBudget {
    /// The budget an integer of the request names: `-1`, or a count from 0 that fits in 32 bits.
    #[must_use]
    pub fn from_wire(value: i64) -> Option<Self> {
        if value == -1 {
            return Some(Self::Unbounded);
        }
        u32::try_from(value).ok().map(Self::Tokens)
    }

    /// The integer the request carries.
    #[must_use]
    pub fn wire(self) -> i64 {
        match self {
            Self::Unbounded => -1,
            Self::Tokens(tokens) => i64::from(tokens),
        }
    }
}

impl fmt::Display for ReasoningBudget {
    /// `unbounded`, or the count of tokens.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unbounded => f.write_str("unbounded"),
            Self::Tokens(tokens) => write!(f, "{tokens}"),
        }
    }
}

impl Serialize for ReasoningBudget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.wire())
    }
}

impl<'de> Deserialize<'de> for ReasoningBudget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = i64::deserialize(deserializer)?;
        Self::from_wire(value).ok_or_else(|| {
            D::Error::custom(format!(
                "a reasoning budget is -1 (unbounded) or a count of tokens from 0 to {}, and this is {value}",
                u32::MAX
            ))
        })
    }
}

/// The request field name that carries [`ReasoningBudget`] on the wire: `"reasoning_budget"` by default, or another
/// server's field name (such as `"reasoning_budget_tokens"` for Strata), set per engine and never guessed from the
/// server's name or address (design §3.4).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BudgetField(String);

impl BudgetField {
    /// The default field name, sent whenever no engine entry overrides it.
    pub const DEFAULT: &'static str = "reasoning_budget";

    /// The longest accepted field name.
    const MAX_LEN: usize = 64;

    /// Top-level keys [`ChatRequest::body`] already writes, which a budget field name must not collide with.
    const RESERVED: [&'static str; 12] = [
        "model",
        "max_tokens",
        "temperature",
        "tool_choice",
        "parallel_tool_calls",
        "reasoning_effort",
        "thinking",
        "stream",
        "stream_options",
        "tools",
        "chat_template_kwargs",
        "messages",
    ];

    /// A budget field name checked against the identifier and collision rules.
    ///
    /// # Errors
    ///
    /// [`WireError::BadBudgetField`] when `name` is empty, longer than 64 characters, holds a character outside ASCII
    /// letters, digits, `_` and `-`, or names one of the request's own fixed keys.
    pub fn new(name: &str) -> Result<Self, WireError> {
        let len = name.chars().count();
        let valid_chars = name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if len == 0 || len > Self::MAX_LEN || !valid_chars {
            return Err(WireError::BadBudgetField {
                given: name.to_owned(),
                why: "is not a valid budget field name",
            });
        }
        if Self::RESERVED.contains(&name) {
            return Err(WireError::BadBudgetField {
                given: name.to_owned(),
                why: "names a reserved request field",
            });
        }
        Ok(Self(name.to_owned()))
    }

    /// The field name as written on the wire.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is the default field name (`"reasoning_budget"`).
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.0 == Self::DEFAULT
    }
}

impl Default for BudgetField {
    fn default() -> Self {
        Self(Self::DEFAULT.to_owned())
    }
}

impl fmt::Display for BudgetField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for BudgetField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for BudgetField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::new(&text).map_err(D::Error::custom)
    }
}

/// Whether `field` is absent or the default `"reasoning_budget"`, so default journal lines omit it.
#[expect(
    clippy::ref_option,
    reason = "serde's `skip_serializing_if` passes a reference to the field type"
)]
fn is_default_budget_field(field: &Option<BudgetField>) -> bool {
    field.as_ref().is_none_or(BudgetField::is_default)
}

/// One host-supplied extra top-level JSON field name on a chat request (`output_lang`, `cache`,
/// `timings_per_token`, `response_format`, …): checked against the identifier and reserved-key rules so it can
/// never collide with the request's own fields, `stream`, the header keys, or `messages` (design §3.2, §3.4).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExtraField(String);

impl ExtraField {
    /// The longest accepted extra field name.
    const MAX_LEN: usize = 64;

    /// Top-level keys [`ChatRequest::body`] or [`RequestFields`] already own, which an extra field must not shadow.
    const RESERVED: [&'static str; 14] = [
        "model",
        "max_tokens",
        "temperature",
        "tool_choice",
        "parallel_tool_calls",
        "reasoning_effort",
        "thinking",
        "reasoning_budget",
        "budget_field",
        "stream",
        "stream_options",
        "tools",
        "chat_template_kwargs",
        "messages",
    ];

    /// An extra field name checked against the identifier and collision rules.
    ///
    /// # Errors
    ///
    /// [`WireError::BadExtraField`] when `name` is empty, longer than 64 characters, holds a character outside ASCII
    /// letters, digits, `_` and `-`, or names one of the request's own reserved keys.
    pub fn new(name: &str) -> Result<Self, WireError> {
        let len = name.chars().count();
        let valid_chars = name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if len == 0 || len > Self::MAX_LEN || !valid_chars {
            return Err(WireError::BadExtraField {
                given: name.to_owned(),
                why: "is not a valid extra request field name",
            });
        }
        if Self::RESERVED.contains(&name) {
            return Err(WireError::BadExtraField {
                given: name.to_owned(),
                why: "names a reserved request field",
            });
        }
        Ok(Self(name.to_owned()))
    }

    /// The field name as written on the wire.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExtraField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ExtraField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ExtraField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::new(&text).map_err(D::Error::custom)
    }
}

/// What a host asks of a model's reasoning through request fields: a level, the switch, a budget (and the wire field
/// name that carries it when not the default), any of them or none. None is the request every earlier build wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reasoning {
    /// `reasoning_effort`.
    pub effort: Option<ReasoningEffort>,
    /// `thinking`.
    pub thinking: Option<Thinking>,
    /// Thinking budget value (`-1` or token count).
    pub budget: Option<ReasoningBudget>,
    /// Wire field name for `budget` when not [`BudgetField::DEFAULT`]; ignored when `budget` is `None`.
    pub budget_field: Option<BudgetField>,
}

impl Reasoning {
    /// The JSON field name that carries `budget` on the wire (`"reasoning_budget"` when unset).
    #[must_use]
    pub fn budget_field_name(&self) -> &str {
        self.budget_field
            .as_ref()
            .map_or(BudgetField::DEFAULT, BudgetField::as_str)
    }

    /// These reasoning asks with `field` carrying any budget they hold (normalising the default name to `None`, and
    /// leaving `budget_field` as `None` when no budget is asked).
    #[must_use]
    pub fn with_budget_field(mut self, field: Option<BudgetField>) -> Self {
        self.budget_field = self
            .budget
            .and_then(|_| field.filter(|name| !name.is_default()));
        self
    }
}

/// The wire version and reasoning rule a header fixes for its series.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireProfile {
    /// Which bytes a message is.
    pub version: WireVersion,
    /// Whether reasoning is sent back.
    pub reasoning: ReasoningRule,
}

impl Default for WireVersion {
    fn default() -> Self {
        Self::CURRENT
    }
}

/// A value that cannot go on the wire as given.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum WireError {
    /// The text is not one JSON value.
    #[error("not_json: {detail} — pass the value as JSON text, or build it with serde")]
    NotJson {
        /// What the JSON reader said.
        detail: String,
    },
    /// Tool specs must be one JSON array.
    #[error(
        "not_an_array: tool specs are `{found}`, not a JSON array — pass the list of tool specs"
    )]
    NotAnArray {
        /// The value's first character.
        found: char,
    },
    /// Render settings must be one JSON object.
    #[error(
        "not_an_object: render settings are `{found}`, not a JSON object — pass the `chat_template_kwargs` object"
    )]
    NotAnObject {
        /// The value's first character.
        found: char,
    },
    /// The JSON text holds a line break between its tokens, which would split a journal line.
    #[error(
        "line_break: the JSON text holds a line break — pass it compact (serde_json::to_string writes it so)"
    )]
    LineBreak,
    /// A temperature that JSON cannot carry.
    #[error(
        "not_finite: temperature {value} is not a finite number — pass a finite temperature or none"
    )]
    NotFinite {
        /// The value as given.
        value: f64,
    },
    /// A thinking-budget field name that is not a valid or allowed request key.
    #[error(
        "bad_budget_field: `{given}` {why} — pass 1 to 64 ASCII letters, digits, `_` or `-`, not a reserved request field"
    )]
    BadBudgetField {
        /// The value as given.
        given: String,
        /// Why it was refused.
        why: &'static str,
    },
    /// A host-supplied extra request field name that is invalid, reserved, or collides with the active budget field.
    #[error(
        "bad_extra_field: `{given}` {why} — pass 1 to 64 ASCII letters, digits, `_` or `-`, not a reserved or active budget request field"
    )]
    BadExtraField {
        /// The value as given.
        given: String,
        /// Why it was refused.
        why: &'static str,
    },
}

/// Parses `text` as one JSON value kept byte for byte, refusing line breaks (a journal holds one entry a line).
fn raw_json(text: &str) -> Result<Box<RawValue>, WireError> {
    if text.contains(['\n', '\r']) {
        return Err(WireError::LineBreak);
    }
    RawValue::from_string(text.to_owned()).map_err(|error| WireError::NotJson {
        detail: error.to_string(),
    })
}

/// The first character of a raw JSON value, for a shape check and an error message.
fn first_char(raw: &RawValue) -> char {
    raw.get().chars().next().unwrap_or(' ')
}

/// Defines a raw-JSON newtype of one shape (`[` or `{`): the bytes the host gave, compact, kept exactly.
macro_rules! raw_json_type {
    ($(#[$doc:meta])* $name:ident, $open:literal, $error:ident) => {
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(Box<RawValue>);

        impl $name {
            /// Serialises `value` compactly, as `serde_json::to_string` writes it.
            ///
            /// # Errors
            ///
            #[doc = concat!("[`WireError::NotJson`] when `value` does not serialise; [`WireError::", stringify!($error), "`] when it is another shape.")]
            pub fn new<T: Serialize + ?Sized>(value: &T) -> Result<Self, WireError> {
                let raw = serde_json::value::to_raw_value(value).map_err(|error| WireError::NotJson {
                    detail: error.to_string(),
                })?;
                Self::checked(raw)
            }

            /// Keeps `text` byte for byte: what a host sends is what the journal keeps and the wire carries.
            ///
            /// # Errors
            ///
            #[doc = concat!("[`WireError::NotJson`] when `text` is not one JSON value; [`WireError::LineBreak`] when it holds a line break; [`WireError::", stringify!($error), "`] when it is another shape.")]
            pub fn from_json(text: &str) -> Result<Self, WireError> {
                Self::checked(raw_json(text)?)
            }

            /// The JSON text, exactly as kept.
            #[must_use]
            pub fn as_json(&self) -> &str {
                self.0.get()
            }

            /// Accepts `raw` when it has this type's shape and no line break.
            fn checked(raw: Box<RawValue>) -> Result<Self, WireError> {
                if raw.get().contains(['\n', '\r']) {
                    return Err(WireError::LineBreak);
                }
                match first_char(&raw) {
                    $open => Ok(Self(raw)),
                    found => Err(WireError::$error { found }),
                }
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                self.as_json() == other.as_json()
            }
        }

        impl Eq for $name {}

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.as_json())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.0.serialize(serializer)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::checked(Box::<RawValue>::deserialize(deserializer)?).map_err(D::Error::custom)
            }
        }
    };
}

raw_json_type!(
    /// A session's tool specs as the JSON array sent in `tools`, byte for byte (design §3.1, §7.6).
    ToolSpecs,
    '[',
    NotAnArray
);

raw_json_type!(
    /// A session's render settings as the JSON object sent in `chat_template_kwargs`, byte for byte.
    RenderSettings,
    '{',
    NotAnObject
);

/// What a template renders before the first message: `"tools":[…]`, then `,"chat_template_kwargs":{…}`, each only
/// when set; empty when neither is. It enters the digest's `d₀` exactly as [`ChatRequest::body`] writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireHeader {
    /// The bytes the digest and the body hold.
    bytes: Arc<[u8]>,
    /// Whether the tool list holds a tool.
    lists_tools: bool,
}

impl WireHeader {
    /// The header for these tool specs and render settings.
    #[must_use]
    pub fn new(tools: Option<&ToolSpecs>, settings: Option<&RenderSettings>) -> Self {
        // The host's bytes are kept as given, so an empty list may be `[]` or `[ ]`: a list holds a tool when more than
        // brackets and white space is in it.
        let lists_tools = tools.is_some_and(|tools| {
            !tools
                .as_json()
                .trim_matches(|c: char| matches!(c, '[' | ']') || c.is_whitespace())
                .is_empty()
        });
        let mut out = Vec::new();
        if let Some(tools) = tools {
            out.extend_from_slice(b"\"tools\":");
            out.extend_from_slice(tools.as_json().as_bytes());
        }
        if let Some(settings) = settings {
            if !out.is_empty() {
                out.push(b',');
            }
            out.extend_from_slice(b"\"chat_template_kwargs\":");
            out.extend_from_slice(settings.as_json().as_bytes());
        }
        Self {
            bytes: Arc::from(out),
            lists_tools,
        }
    }

    /// The header's bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Whether the header lists a tool: a request with this header can be answered with a call.
    #[must_use]
    pub const fn lists_tools(&self) -> bool {
        self.lists_tools
    }
}

/// One message's bytes, made once when the entry that closes it is written and shared by every request that sends
/// it. Only this module makes one, so every message follows the wire function.
#[derive(Clone, PartialEq, Eq)]
pub struct WireMessage(Arc<[u8]>);

impl WireMessage {
    /// The message's bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The system message: `{"role":"system","content":…}`.
    pub(crate) fn system(text: &str) -> Self {
        let mut out = open("system", text.len());
        write_json_str(&mut out, text);
        close(out)
    }

    /// One user message: `parts` in order. All texts, the content is one string, the texts joined by a blank line
    /// (design §3.4, D12). With an image among them it is an array: a run of texts is one text part, joined the same
    /// way, and an image is one `image_url` part.
    pub(crate) fn user(parts: &[UserPart<'_>]) -> Self {
        if parts.iter().all(UserPart::is_text) {
            Self::user_text(parts)
        } else {
            Self::user_array(parts)
        }
    }

    /// A user message of texts only.
    fn user_text(parts: &[UserPart<'_>]) -> Self {
        let mut out = open("user", parts.iter().map(UserPart::size).sum::<usize>() + 2);
        out.push(b'"');
        write_text_run(&mut out, parts);
        out.push(b'"');
        close(out)
    }

    /// A user message whose content is an array of parts.
    fn user_array(parts: &[UserPart<'_>]) -> Self {
        let mut out = open("user", parts.iter().map(UserPart::size).sum::<usize>() + 64);
        out.push(b'[');
        for (n, run) in parts
            .chunk_by(|a, b| a.is_text() && b.is_text())
            .enumerate()
        {
            if n > 0 {
                out.push(b',');
            }
            if let [UserPart::Image(image)] = run {
                out.extend_from_slice(br#"{"type":"image_url","image_url":{"url":""#);
                image.write_data_url(&mut out);
                out.extend_from_slice(br#""}}"#);
            } else {
                out.extend_from_slice(br#"{"type":"text","text":""#);
                write_text_run(&mut out, run);
                out.extend_from_slice(br#""}"#);
            }
        }
        out.push(b']');
        close(out)
    }

    /// An assistant message: its text (`null` when there are calls and no text), its reasoning when the rule sends
    /// it and it is not empty, and its calls with their argument strings as received.
    pub(crate) fn assistant(answer: &Answer, rule: ReasoningRule) -> Self {
        let size = answer.text.len()
            + answer.reasoning.len()
            + answer
                .calls
                .iter()
                .map(|call| call.arguments.len() + call.name.as_str().len() + 64)
                .sum::<usize>();
        let mut out = open("assistant", size);
        if answer.text.is_empty() && !answer.calls.is_empty() {
            out.extend_from_slice(b"null");
        } else {
            write_json_str(&mut out, &answer.text);
        }
        if rule == ReasoningRule::Send && !answer.reasoning.is_empty() {
            out.extend_from_slice(b",\"reasoning_content\":");
            write_json_str(&mut out, &answer.reasoning);
        }
        if !answer.calls.is_empty() {
            out.extend_from_slice(b",\"tool_calls\":[");
            for (n, call) in answer.calls.iter().enumerate() {
                if n > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(b"{\"id\":");
                write_json_str(&mut out, call.id.as_str());
                out.extend_from_slice(b",\"type\":\"function\",\"function\":{\"name\":");
                write_json_str(&mut out, call.name.as_str());
                out.extend_from_slice(b",\"arguments\":");
                write_json_str(&mut out, &call.arguments);
                out.extend_from_slice(b"}}");
            }
            out.push(b']');
        }
        close(out)
    }

    /// A tool message: the result's text and the call it answers.
    pub(crate) fn tool(call: &CallId, result: &ToolResult) -> Self {
        let content = tool_content(result);
        let mut out = open("tool", content.len() + call.as_str().len() + 20);
        write_json_str(&mut out, &content);
        out.extend_from_slice(b",\"tool_call_id\":");
        write_json_str(&mut out, call.as_str());
        close(out)
    }
}

/// One piece of a user message: a text, or an image whose bytes were checked against their hash. The only
/// constructor of a message that takes an image is [`WireMessage::user`]; the system, assistant and tool messages take
/// texts, so an image in one of those, or an unchecked one anywhere, cannot be built.
#[derive(Clone, Copy, Debug)]
pub(crate) enum UserPart<'a> {
    /// A text.
    Text(&'a str),
    /// An image.
    Image(&'a SentImage),
}

impl UserPart<'_> {
    /// Whether the part is a text.
    const fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    /// About how many bytes the part writes, for the buffer's size.
    fn size(&self) -> usize {
        match self {
            Self::Text(text) => text.len() + 2,
            Self::Image(image) => image.data_url_len() + 48,
        }
    }
}

/// Writes the texts of `run`, joined by a blank line, as the inside of a JSON string; a part that is an image has no
/// text and is left out (a run holds none).
fn write_text_run(out: &mut Vec<u8>, run: &[UserPart<'_>]) {
    let texts = run.iter().filter_map(|part| match part {
        UserPart::Text(text) => Some(*text),
        UserPart::Image(_) => None,
    });
    for (n, text) in texts.enumerate() {
        if n > 0 {
            out.extend_from_slice(br"\n\n");
        }
        escape_into(out, text);
    }
}

impl fmt::Debug for WireMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WireMessage({})", String::from_utf8_lossy(&self.0))
    }
}

/// Starts a message: `{"role":<role>,"content":`, with room for about `size` more bytes.
fn open(role: &str, size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size + 40);
    out.extend_from_slice(b"{\"role\":");
    write_json_str(&mut out, role);
    out.extend_from_slice(b",\"content\":");
    out
}

/// Ends a message and freezes its bytes.
fn close(mut out: Vec<u8>) -> WireMessage {
    out.push(b'}');
    WireMessage(Arc::from(out))
}

/// The text a tool message carries for each result (design §3.1's `tool` row). A result other than output names
/// itself first, so the model reads what happened by a name it can repeat.
pub(crate) fn tool_content(result: &ToolResult) -> Cow<'_, str> {
    match result {
        ToolResult::Output { text, .. } => Cow::Borrowed(text),
        ToolResult::Error { name, message } => Cow::Owned(format!("{name}: {message}")),
        ToolResult::Rejected { why: Some(why) } => Cow::Owned(format!("rejected: {why}")),
        ToolResult::Rejected { why: None } => Cow::Borrowed("rejected: the call was not allowed"),
        ToolResult::Cancelled => {
            Cow::Borrowed("cancelled: the call was cancelled before it finished")
        }
        ToolResult::NotRun => Cow::Borrowed("not_run: the call was not run"),
        ToolResult::Interrupted => Cow::Borrowed(
            "interrupted: the call started and was stopped before it returned; its effect is unknown",
        ),
    }
}

/// Writes `text` as a JSON string: `"` and `\` escaped, `\b \f \n \r \t` by their short forms, every other control
/// character as `\u00xx` (lowercase hex), everything else as its UTF-8 bytes. This is the wire's one string rule.
pub fn write_json_str(out: &mut Vec<u8>, text: &str) {
    out.reserve(text.len() + 2);
    out.push(b'"');
    escape_into(out, text);
    out.push(b'"');
}

/// The inside of a JSON string for `text`, by [`write_json_str`]'s rule.
fn escape_into(out: &mut Vec<u8>, text: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = text.as_bytes();
    let mut start = 0;
    for (at, &byte) in bytes.iter().enumerate() {
        let short: &[u8] = match byte {
            b'"' => br#"\""#,
            b'\\' => br"\\",
            b'\n' => br"\n",
            b'\r' => br"\r",
            b'\t' => br"\t",
            0x08 => br"\b",
            0x0c => br"\f",
            0x00..=0x1f => b"",
            _ => continue,
        };
        out.extend_from_slice(bytes.get(start..at).unwrap_or_default());
        if short.is_empty() {
            let high = HEX.get(usize::from(byte >> 4)).copied().unwrap_or(b'0');
            let low = HEX.get(usize::from(byte & 0x0f)).copied().unwrap_or(b'0');
            out.extend_from_slice(&[b'\\', b'u', b'0', b'0', high, low]);
        } else {
            out.extend_from_slice(short);
        }
        start = at + 1;
    }
    out.extend_from_slice(bytes.get(start..).unwrap_or_default());
}

/// Writes `value` as compact JSON using [`write_json_str`] for every string and object key so string escaping and
/// sorted object key order stay deterministic and independent of a dependency's formatting choices.
fn write_json_value(out: &mut Vec<u8>, value: &serde_json::Value) {
    match value {
        serde_json::Value::Null => out.extend_from_slice(b"null"),
        serde_json::Value::Bool(true) => out.extend_from_slice(b"true"),
        serde_json::Value::Bool(false) => out.extend_from_slice(b"false"),
        serde_json::Value::Number(number) => out.extend_from_slice(number.to_string().as_bytes()),
        serde_json::Value::String(text) => write_json_str(out, text),
        serde_json::Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_json_value(out, item);
            }
            out.push(b']');
        }
        serde_json::Value::Object(entries) => {
            out.push(b'{');
            // Fast path when keys are already sorted (serde_json's default BTreeMap); fall back to sorting
            // via crate::sort::by if a linking host enables `serde_json/preserve_order` (R42).
            if entries.keys().is_sorted() {
                for (index, (key, entry)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push(b',');
                    }
                    write_json_str(out, key);
                    out.push(b':');
                    write_json_value(out, entry);
                }
            } else {
                let mut pairs: Vec<(&String, &serde_json::Value)> = entries.iter().collect();
                crate::sort::by(&mut pairs, |left, right| {
                    left.0.as_str().cmp(right.0.as_str())
                });
                for (index, (key, entry)) in pairs.into_iter().enumerate() {
                    if index > 0 {
                        out.push(b',');
                    }
                    write_json_str(out, key);
                    out.push(b':');
                    write_json_value(out, entry);
                }
            }
            out.push(b'}');
        }
    }
}

/// A sampling temperature: a finite number, so JSON can carry it.
#[derive(Clone, Copy, Debug)]
pub struct Temperature(f64);

impl Temperature {
    /// A temperature of `value`.
    ///
    /// # Errors
    ///
    /// [`WireError::NotFinite`] for NaN or an infinity.
    pub fn new(value: f64) -> Result<Self, WireError> {
        if value.is_finite() {
            Ok(Self(value))
        } else {
            Err(WireError::NotFinite { value })
        }
    }

    /// The temperature as a number.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl PartialEq for Temperature {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0).is_eq()
    }
}

impl Eq for Temperature {}

impl Serialize for Temperature {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.0)
    }
}

impl<'de> Deserialize<'de> for Temperature {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(f64::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

/// Which tool calls the request allows or requires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolChoice {
    /// `"auto"`: the model decides.
    Auto,
    /// `"none"`: no call.
    None,
    /// `"required"`: at least one call.
    Required,
    /// `{"type":"function","function":{"name":…}}`: this tool.
    Function(ToolName),
}

/// A request's own fields: they go in the body and the `assistant` entry, never in the digest (design §3.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestFields {
    /// The served model's name, as `model` sends it.
    pub model: ModelName,
    /// `max_tokens`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<Tokens>,
    /// `temperature`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Temperature>,
    /// `tool_choice`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    /// `parallel_tool_calls`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    /// `reasoning_effort`, when a host asked for one: a request without it is the request every earlier build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// `thinking`, when a host asked for it, after `reasoning_effort`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Thinking>,
    /// `reasoning_budget`, when a host asked for one, after `thinking`: `-1` or a count of tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_budget: Option<ReasoningBudget>,
    /// The JSON field name that carries `reasoning_budget` on the wire when not [`BudgetField::DEFAULT`]. Absent when
    /// the default name is used, so default requests and journal lines stay byte for byte unchanged.
    #[serde(default, skip_serializing_if = "is_default_budget_field")]
    pub budget_field: Option<BudgetField>,
    /// Host-supplied extra top-level JSON fields (`output_lang`, `cache`, `timings_per_token`, `response_format`, …),
    /// written in sorted key order after the built-in fields and before `stream`. Empty by default and omitted when
    /// empty so default requests and journal lines stay byte for byte unchanged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<ExtraField, serde_json::Value>,
}

impl RequestFields {
    /// The fields of a request that sets only `model`.
    #[must_use]
    pub fn model(model: ModelName) -> Self {
        Self {
            model,
            max_tokens: None,
            temperature: None,
            tool_choice: None,
            parallel_tool_calls: None,
            reasoning_effort: None,
            thinking: None,
            reasoning_budget: None,
            budget_field: None,
            extra: BTreeMap::new(),
        }
    }

    /// Adds or replaces one host-supplied extra top-level JSON field on this request.
    ///
    /// # Errors
    ///
    /// [`WireError::BadExtraField`] when `name` collides with this request's active `budget_field`.
    pub fn with_extra(
        mut self,
        name: ExtraField,
        value: serde_json::Value,
    ) -> Result<Self, WireError> {
        self.check_extra_collision(&name)?;
        self.extra.insert(name, value);
        Ok(self)
    }

    /// Merges `extra` into this request's extra top-level JSON fields.
    ///
    /// # Errors
    ///
    /// [`WireError::BadExtraField`] when any key collides with this request's active `budget_field`.
    pub fn with_extras(
        mut self,
        extra: BTreeMap<ExtraField, serde_json::Value>,
    ) -> Result<Self, WireError> {
        for name in extra.keys() {
            self.check_extra_collision(name)?;
        }
        self.extra.extend(extra);
        Ok(self)
    }

    /// Replaces this request's extra top-level JSON fields with `extra`.
    ///
    /// # Errors
    ///
    /// [`WireError::BadExtraField`] when any key collides with this request's active `budget_field`.
    pub fn replace_extras(
        mut self,
        extra: BTreeMap<ExtraField, serde_json::Value>,
    ) -> Result<Self, WireError> {
        for name in extra.keys() {
            self.check_extra_collision(name)?;
        }
        self.extra = extra;
        Ok(self)
    }

    /// The host-supplied extra top-level JSON fields carried by this request.
    #[must_use]
    pub const fn extra_fields(&self) -> &BTreeMap<ExtraField, serde_json::Value> {
        &self.extra
    }

    /// Checks whether `name` collides with an active custom `budget_field` on this request.
    fn check_extra_collision(&self, name: &ExtraField) -> Result<(), WireError> {
        let collides = self
            .budget_field
            .as_ref()
            .is_some_and(|field| field.as_str() == name.as_str())
            || (self.reasoning_budget.is_some() && name.as_str() == self.budget_field_name());
        if collides {
            return Err(WireError::BadExtraField {
                given: name.as_str().to_owned(),
                why: "collides with the active budget_field",
            });
        }
        Ok(())
    }

    /// These fields with `reasoning` as the request's reasoning fields. When `extra` may already hold a key matching
    /// `reasoning`'s custom `budget_field`, prefer [`RequestFields::try_reasoning`] so collisions are refused by name.
    #[must_use]
    pub fn reasoning(self, reasoning: Reasoning) -> Self {
        let budget_field = reasoning
            .budget
            .and_then(|_| reasoning.budget_field.filter(|name| !name.is_default()));
        Self {
            reasoning_effort: reasoning.effort,
            thinking: reasoning.thinking,
            reasoning_budget: reasoning.budget,
            budget_field,
            ..self
        }
    }

    /// These fields with `reasoning` as the request's reasoning fields, refusing a custom `budget_field` that collides
    /// with an existing key in `extra`.
    ///
    /// # Errors
    ///
    /// [`WireError::BadExtraField`] when `reasoning.budget` is set and its wire field name matches an existing key in
    /// `self.extra`.
    pub fn try_reasoning(self, reasoning: Reasoning) -> Result<Self, WireError> {
        if reasoning.budget.is_some() {
            let budget_name = reasoning.budget_field_name();
            if self.extra.keys().any(|name| name.as_str() == budget_name) {
                return Err(WireError::BadExtraField {
                    given: budget_name.to_owned(),
                    why: "collides with an extra request field",
                });
            }
        }
        Ok(self.reasoning(reasoning))
    }

    /// The reasoning fields the request carries.
    #[must_use]
    pub fn reasoning_of(&self) -> Reasoning {
        Reasoning {
            effort: self.reasoning_effort,
            thinking: self.thinking,
            budget: self.reasoning_budget,
            budget_field: self
                .reasoning_budget
                .and_then(|_| self.budget_field.clone().filter(|name| !name.is_default())),
        }
    }

    /// The JSON field name that carries `reasoning_budget` on the wire (`"reasoning_budget"` by default).
    #[must_use]
    pub fn budget_field_name(&self) -> &str {
        self.budget_field
            .as_ref()
            .map_or(BudgetField::DEFAULT, BudgetField::as_str)
    }

    /// Writes `"model":…` and each set field, comma-separated, in the order the fields are declared.
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"\"model\":");
        write_json_str(out, self.model.as_str());
        if let Some(max_tokens) = self.max_tokens {
            out.extend_from_slice(b",\"max_tokens\":");
            out.extend_from_slice(max_tokens.get().to_string().as_bytes());
        }
        if let Some(temperature) = self.temperature {
            // Rust's shortest round-trip form: never an exponent, never NaN (the type is finite).
            out.extend_from_slice(b",\"temperature\":");
            out.extend_from_slice(temperature.get().to_string().as_bytes());
        }
        if let Some(choice) = &self.tool_choice {
            out.extend_from_slice(b",\"tool_choice\":");
            match choice {
                ToolChoice::Auto => out.extend_from_slice(b"\"auto\""),
                ToolChoice::None => out.extend_from_slice(b"\"none\""),
                ToolChoice::Required => out.extend_from_slice(b"\"required\""),
                ToolChoice::Function(name) => {
                    out.extend_from_slice(b"{\"type\":\"function\",\"function\":{\"name\":");
                    write_json_str(out, name.as_str());
                    out.extend_from_slice(b"}}");
                }
            }
        }
        if let Some(parallel) = self.parallel_tool_calls {
            out.extend_from_slice(b",\"parallel_tool_calls\":");
            out.extend_from_slice(if parallel { b"true" } else { b"false" });
        }
        if let Some(effort) = self.reasoning_effort {
            out.extend_from_slice(b",\"reasoning_effort\":\"");
            out.extend_from_slice(effort.word().as_bytes());
            out.push(b'"');
        }
        if let Some(Thinking::Disabled) = self.thinking {
            out.extend_from_slice(b",\"thinking\":{\"type\":\"disabled\"}");
        }
        if let Some(budget) = self.reasoning_budget {
            out.push(b',');
            write_json_str(out, self.budget_field_name());
            out.push(b':');
            out.extend_from_slice(budget.wire().to_string().as_bytes());
        }
        for (name, value) in &self.extra {
            // Defensive duplicate-key guard if a caller bypassed `with_extra`/`try_reasoning` via direct `pub` field
            // mutation or infallible `reasoning(...)` after setting `extra`.
            if self.reasoning_budget.is_some() && name.as_str() == self.budget_field_name() {
                continue;
            }
            out.push(b',');
            write_json_str(out, name.as_str());
            out.push(b':');
            write_json_value(out, value);
        }
    }
}

/// One chat request: the header, the system message then the projection, the request's fields, and the digest of
/// exactly the header and message bytes [`ChatRequest::body`] writes.
///
/// The messages are the session's shared byte strings (`Arc<[u8]>`): a request holds one pointer a message and copies
/// no message bytes; the body is the one copy, made when it is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRequest {
    /// The header, as `d₀` hashed it.
    header: WireHeader,
    /// The system message, then the projection.
    messages: Vec<WireMessage>,
    /// `model` and the set fields.
    fields: RequestFields,
    /// The chain's last value over `header` and `messages`.
    digest: PrefixDigest,
}

/// The fixed bytes between the fields and the header.
const STREAM: &[u8] = b",\"stream\":true,\"stream_options\":{\"include_usage\":true}";

impl ChatRequest {
    /// A request whose digest is computed here, over every message. The projection builds its requests with the
    /// chain it keeps, hashing only new messages; this is for a request made outside a session.
    #[must_use]
    pub fn new(
        version: WireVersion,
        header: WireHeader,
        messages: Vec<WireMessage>,
        fields: RequestFields,
    ) -> Self {
        let digest = messages.iter().fold(
            PrefixDigest::root(version, header.as_bytes()),
            |digest, message| digest.extend(message.as_bytes()),
        );
        Self::from_parts(header, messages, fields, digest)
    }

    /// A request from a digest the caller computed over exactly `header` and `messages`.
    pub(crate) fn from_parts(
        header: WireHeader,
        messages: Vec<WireMessage>,
        fields: RequestFields,
        digest: PrefixDigest,
    ) -> Self {
        Self {
            header,
            messages,
            fields,
            digest,
        }
    }

    /// The same messages under other fields: the digest does not change, since no field enters it.
    #[must_use]
    pub fn with_fields(self, fields: RequestFields) -> Self {
        Self { fields, ..self }
    }

    /// This request with `tool_choice` `none`, when its header lists tools: the server is asked to answer with text and
    /// no call, and nothing else moves (the digest and the messages are the same, and so is every other field). A
    /// request that lists none is returned as it is: OpenAI's chat protocol refuses `tool_choice` on a request with no
    /// `tools`, and there is no call to refuse.
    #[must_use]
    pub fn without_calls(self) -> Self {
        if !self.header.lists_tools() {
            return self;
        }
        let Self {
            header,
            messages,
            fields,
            digest,
        } = self;
        let fields = RequestFields {
            tool_choice: Some(ToolChoice::None),
            ..fields
        };
        Self::from_parts(header, messages, fields, digest)
    }

    /// The header.
    #[must_use]
    pub fn header(&self) -> &WireHeader {
        &self.header
    }

    /// The system message, then the projection.
    #[must_use]
    pub fn messages(&self) -> &[WireMessage] {
        &self.messages
    }

    /// The request's own fields.
    #[must_use]
    pub fn fields(&self) -> &RequestFields {
        &self.fields
    }

    /// The prefix digest of the header and messages (design §3.2).
    #[must_use]
    pub fn digest(&self) -> PrefixDigest {
        self.digest
    }

    /// The request body: `{"model":…,<fields>,"stream":true,"stream_options":{"include_usage":true},<header>,
    /// "messages":[m₀,m₁,…]}`, the header and its comma left out when empty. One allocation of the exact size: the
    /// fields, then each part copied once.
    #[must_use]
    pub fn body(&self) -> Vec<u8> {
        let mut fields = Vec::with_capacity(self.fields.model.as_str().len() + 96);
        self.fields.write(&mut fields);
        let header = self.header.as_bytes();
        let messages: usize = self.messages.iter().map(|m| m.as_bytes().len()).sum();
        let size = 1
            + fields.len()
            + STREAM.len()
            + if header.is_empty() {
                0
            } else {
                1 + header.len()
            }
            + b",\"messages\":[".len()
            + messages
            + self.messages.len().saturating_sub(1)
            + 2;

        let mut out = Vec::with_capacity(size);
        out.push(b'{');
        out.extend_from_slice(&fields);
        out.extend_from_slice(STREAM);
        if !header.is_empty() {
            out.push(b',');
            out.extend_from_slice(header);
        }
        out.extend_from_slice(b",\"messages\":[");
        for (n, message) in self.messages.iter().enumerate() {
            if n > 0 {
                out.push(b',');
            }
            out.extend_from_slice(message.as_bytes());
        }
        out.extend_from_slice(b"]}");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Call;

    fn text(message: &WireMessage) -> &str {
        std::str::from_utf8(message.as_bytes()).unwrap()
    }

    #[test]
    fn each_message_shape_has_its_exact_bytes() {
        assert_eq!(
            text(&WireMessage::system("Be terse.")),
            r#"{"role":"system","content":"Be terse."}"#,
            "system: role then content"
        );
        assert_eq!(
            text(&WireMessage::user(&[
                UserPart::Text("Summary."),
                UserPart::Text("Next \"step\"?")
            ])),
            r#"{"role":"user","content":"Summary.\n\nNext \"step\"?"}"#,
            "user parts are joined by a blank line inside one escaped string"
        );
        let calls = Answer {
            text: String::new(),
            reasoning: "think".into(),
            calls: vec![Call {
                id: CallId::new("c1"),
                name: ToolName::new("read"),
                arguments: r#"{"path": "a"}"#.into(),
            }],
            finish: Some("tool_calls".into()),
        };
        assert_eq!(
            text(&WireMessage::assistant(&calls, ReasoningRule::Send)),
            r#"{"role":"assistant","content":null,"reasoning_content":"think","tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\": \"a\"}"}}]}"#,
            "a call turn with no text has null content, its reasoning, and its argument string as received"
        );
        assert_eq!(
            text(&WireMessage::assistant(&calls, ReasoningRule::Drop)),
            r#"{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\": \"a\"}"}}]}"#,
            "under the drop rule no reasoning is sent"
        );
        let plain = Answer {
            text: "Red.".into(),
            ..Answer::default()
        };
        assert_eq!(
            text(&WireMessage::assistant(&plain, ReasoningRule::Send)),
            r#"{"role":"assistant","content":"Red."}"#,
            "empty reasoning and no calls leave both keys out"
        );
        assert_eq!(
            text(&WireMessage::tool(&CallId::new("c1"), &ToolResult::NotRun)),
            r#"{"role":"tool","content":"not_run: the call was not run","tool_call_id":"c1"}"#,
            "tool: content then the call it answers"
        );
    }

    #[test]
    fn strings_escape_quotes_backslashes_and_control_characters_only() {
        let mut out = Vec::new();
        write_json_str(&mut out, "a\"b\\c\u{1}\u{8}\t\n\r\u{c}\u{1f}/é\u{7f}");
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            "\"a\\\"b\\\\c\\u0001\\b\\t\\n\\r\\f\\u001f/é\u{7f}\"",
            "short forms where JSON has them, \\u00xx for the rest of C0, nothing else escaped"
        );
        let parsed: String = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            parsed, "a\"b\\c\u{1}\u{8}\t\n\r\u{c}\u{1f}/é\u{7f}",
            "the escaped text is the same string to a JSON reader"
        );
    }

    #[test]
    fn the_body_is_valid_json_for_every_header_shape() {
        let tools = ToolSpecs::new(&serde_json::json!([{"type": "function"}])).unwrap();
        let settings = RenderSettings::from_json(r#"{"enable_thinking":false}"#).unwrap();
        let shapes = [
            (None, None),
            (Some(&tools), None),
            (None, Some(&settings)),
            (Some(&tools), Some(&settings)),
        ];
        for (tools, settings) in shapes {
            let request = ChatRequest::new(
                WireVersion::V1,
                WireHeader::new(tools, settings),
                vec![
                    WireMessage::system("s"),
                    WireMessage::user(&[UserPart::Text("u")]),
                ],
                RequestFields::model(ModelName::new("m")),
            );
            let body = request.body();
            let parsed: serde_json::Value = serde_json::from_slice(&body)
                .unwrap_or_else(|e| panic!("{tools:?} {settings:?}: the body must parse: {e}"));
            assert_eq!(
                parsed.get("tools").is_some(),
                tools.is_some(),
                "`tools` is sent exactly when set"
            );
            assert_eq!(
                parsed.get("chat_template_kwargs").is_some(),
                settings.is_some(),
                "`chat_template_kwargs` is sent exactly when set"
            );
        }
    }

    // 2026-12-12: `reasoning_effort` is a request field a host may set; unset, the body is the one every earlier build wrote
    // (the test below pins those bytes), set, it follows `parallel_tool_calls` and precedes `stream`.
    #[test]
    fn a_reasoning_effort_is_sent_after_the_other_fields_and_only_when_set() {
        let body = |effort: Option<ReasoningEffort>| {
            let fields = RequestFields {
                max_tokens: Some(Tokens::new(64)),
                temperature: Some(Temperature::new(0.7).unwrap()),
                tool_choice: Some(ToolChoice::Required),
                parallel_tool_calls: Some(false),
                reasoning_effort: effort,
                ..RequestFields::model(ModelName::new("m"))
            };
            let request = ChatRequest::new(
                WireVersion::V1,
                WireHeader::new(None, None),
                vec![WireMessage::user(&[UserPart::Text("u")])],
                fields,
            );
            String::from_utf8(request.body()).unwrap()
        };
        let plain = body(None);
        assert!(
            !plain.contains("reasoning_effort"),
            "no effort asked, none sent: {plain}"
        );
        for level in ReasoningEffort::ALL {
            let sent = body(Some(level));
            assert_eq!(
                sent,
                plain.replacen(
                    r#""parallel_tool_calls":false,"#,
                    &format!(
                        r#""parallel_tool_calls":false,"reasoning_effort":"{}","#,
                        level.word()
                    ),
                    1
                ),
                "the one field is added, in the order the fields are declared: {sent}"
            );
            assert_eq!(ReasoningEffort::from_word(level.word()), Some(level));
        }
        assert_eq!(ReasoningEffort::from_word("extreme"), None);
        // The switch is its own field, after the level when both are asked for, and its own bytes.
        let fields = RequestFields {
            thinking: Some(Thinking::Disabled),
            ..RequestFields::model(ModelName::new("m"))
        };
        let mut out = Vec::new();
        fields.write(&mut out);
        assert!(
            String::from_utf8(out)
                .unwrap()
                .ends_with(r#","thinking":{"type":"disabled"}"#),
            "`thinking` is `{{\"type\":\"disabled\"}}`"
        );
    }

    /// The body of a request that asks for `budget`, and for nothing else of reasoning: the whole bytes, as the engine reads
    /// them.
    fn budget_body(budget: Option<ReasoningBudget>) -> String {
        let fields = RequestFields {
            model: ModelName::new("m"),
            max_tokens: Some(Tokens::new(64)),
            temperature: Some(Temperature::new(0.7).unwrap()),
            tool_choice: Some(ToolChoice::Required),
            parallel_tool_calls: Some(false),
            reasoning_effort: None,
            thinking: None,
            reasoning_budget: budget,
            budget_field: None,
            extra: BTreeMap::new(),
        };
        let request = ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(
                Some(&ToolSpecs::from_json("[]").unwrap()),
                Some(&RenderSettings::from_json("{}").unwrap()),
            ),
            vec![
                WireMessage::system("s"),
                WireMessage::user(&[UserPart::Text("u")]),
            ],
            fields,
        );
        String::from_utf8(request.body()).unwrap()
    }

    // 2026-12-12: `reasoning_budget` is a request field a host may set, as `reasoning_effort` is: unset, the body is the one
    // every earlier build wrote (`one_whole_body_has_its_exact_bytes` pins those bytes); set, it follows the other fields and
    // precedes `stream`, and `-1` is written out, never left out.
    #[test]
    fn a_reasoning_budget_has_its_exact_bytes_and_is_sent_only_when_set() {
        assert_eq!(
            budget_body(Some(ReasoningBudget::Tokens(4096))),
            r#"{"model":"m","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false,"reasoning_budget":4096,"stream":true,"stream_options":{"include_usage":true},"tools":[],"chat_template_kwargs":{},"messages":[{"role":"system","content":"s"},{"role":"user","content":"u"}]}"#,
            "a budget of 4096 is one integer after the fields it follows"
        );
        assert_eq!(
            budget_body(Some(ReasoningBudget::Unbounded)),
            budget_body(Some(ReasoningBudget::Tokens(4096))).replacen(
                r#""reasoning_budget":4096"#,
                r#""reasoning_budget":-1"#,
                1
            ),
            "no cap is written as -1"
        );
        let plain = budget_body(None);
        assert!(
            !plain.contains("reasoning_budget"),
            "no budget asked, none sent: {plain}"
        );
        assert_eq!(
            plain.replacen(
                r#""parallel_tool_calls":false,"#,
                r#""parallel_tool_calls":false,"reasoning_budget":0,"#,
                1
            ),
            budget_body(Some(ReasoningBudget::Tokens(0))),
            "a budget of 0 is a budget, and is written"
        );
        // Beside the other reasoning fields it comes last of them, whatever else is asked.
        let fields = RequestFields {
            reasoning_effort: Some(ReasoningEffort::High),
            thinking: Some(Thinking::Disabled),
            reasoning_budget: Some(ReasoningBudget::Tokens(7)),
            ..RequestFields::model(ModelName::new("m"))
        };
        let mut out = Vec::new();
        fields.write(&mut out);
        assert!(
            String::from_utf8(out).unwrap().ends_with(
                r#","reasoning_effort":"high","thinking":{"type":"disabled"},"reasoning_budget":7"#
            ),
            "the budget follows `thinking`"
        );
    }

    #[test]
    fn a_budget_is_minus_one_or_a_count_and_reads_back_from_its_integer() {
        for (value, budget) in [
            (-1, ReasoningBudget::Unbounded),
            (0, ReasoningBudget::Tokens(0)),
            (4096, ReasoningBudget::Tokens(4096)),
            (i64::from(u32::MAX), ReasoningBudget::Tokens(u32::MAX)),
        ] {
            assert_eq!(ReasoningBudget::from_wire(value), Some(budget));
            assert_eq!(budget.wire(), value);
            assert_eq!(
                serde_json::from_str::<ReasoningBudget>(&value.to_string()).unwrap(),
                budget
            );
            assert_eq!(serde_json::to_string(&budget).unwrap(), value.to_string());
        }
        for value in [-2, i64::MIN, i64::from(u32::MAX) + 1] {
            assert_eq!(ReasoningBudget::from_wire(value), None, "{value}");
            assert!(
                serde_json::from_str::<ReasoningBudget>(&value.to_string()).is_err(),
                "{value} is no budget"
            );
        }
        assert_eq!(ReasoningBudget::Unbounded.to_string(), "unbounded");
        assert_eq!(ReasoningBudget::Tokens(1024).to_string(), "1024");
    }

    #[test]
    fn the_budget_is_in_the_request_fields_of_the_journal_only_when_set() {
        let plain = RequestFields::model(ModelName::new("m"));
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"model":"m"}"#,
            "a request with none is the line every earlier build wrote"
        );
        let asked = plain.reasoning(Reasoning {
            budget: Some(ReasoningBudget::Tokens(4096)),
            ..Reasoning::default()
        });
        let line = serde_json::to_string(&asked).unwrap();
        assert_eq!(line, r#"{"model":"m","reasoning_budget":4096}"#);
        let back: RequestFields = serde_json::from_str(&line).unwrap();
        assert_eq!(back, asked);
        assert_eq!(
            back.reasoning_of().budget,
            Some(ReasoningBudget::Tokens(4096))
        );
        // Setting the default name explicitly omits `budget_field` from the journal too.
        let explicit_default = RequestFields::model(ModelName::new("m")).reasoning(Reasoning {
            budget: Some(ReasoningBudget::Tokens(4096)),
            budget_field: Some(BudgetField::default()),
            ..Reasoning::default()
        });
        assert_eq!(
            serde_json::to_string(&explicit_default).unwrap(),
            r#"{"model":"m","reasoning_budget":4096}"#,
            "explicit default budget_field writes the same journal bytes as unset"
        );
        // A custom field name changes only the field name on the wire and round-trips in the journal.
        let custom_field = BudgetField::new("reasoning_budget_tokens").unwrap();
        let custom = RequestFields::model(ModelName::new("m")).reasoning(Reasoning {
            budget: Some(ReasoningBudget::Tokens(4096)),
            budget_field: Some(custom_field.clone()),
            ..Reasoning::default()
        });
        let default_req = ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(None, None),
            vec![WireMessage::user(&[UserPart::Text("u")])],
            asked,
        );
        let custom_req = ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(None, None),
            vec![WireMessage::user(&[UserPart::Text("u")])],
            custom.clone(),
        );
        assert_eq!(
            String::from_utf8(custom_req.body()).unwrap(),
            String::from_utf8(default_req.body()).unwrap().replacen(
                r#""reasoning_budget":4096"#,
                r#""reasoning_budget_tokens":4096"#,
                1
            ),
            "only the field name changes on the wire"
        );
        let custom_line = serde_json::to_string(&custom).unwrap();
        assert_eq!(
            custom_line,
            r#"{"model":"m","reasoning_budget":4096,"budget_field":"reasoning_budget_tokens"}"#
        );
        let custom_back: RequestFields = serde_json::from_str(&custom_line).unwrap();
        assert_eq!(custom_back, custom);
        assert_eq!(custom_back.reasoning_of().budget_field, Some(custom_field));
        // Invalid and reserved field names are refused by name.
        for bad in [
            "",
            "has space",
            "bad\"quote",
            "model",
            "messages",
            "stream",
            "reasoning_effort",
            "thinking",
            &"a".repeat(65),
        ] {
            let err = BudgetField::new(bad).unwrap_err();
            assert!(
                err.to_string().starts_with("bad_budget_field: "),
                "{bad:?}: {err}"
            );
        }
    }

    #[test]
    fn one_whole_body_has_its_exact_bytes() {
        let fields = RequestFields {
            model: ModelName::new("m"),
            max_tokens: Some(Tokens::new(64)),
            temperature: Some(Temperature::new(0.7).unwrap()),
            tool_choice: Some(ToolChoice::Required),
            parallel_tool_calls: Some(false),
            reasoning_effort: None,
            thinking: None,
            reasoning_budget: None,
            budget_field: None,
            extra: BTreeMap::new(),
        };
        let request = ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(
                Some(&ToolSpecs::from_json("[]").unwrap()),
                Some(&RenderSettings::from_json("{}").unwrap()),
            ),
            vec![
                WireMessage::system("s"),
                WireMessage::user(&[UserPart::Text("u")]),
            ],
            fields,
        );
        assert_eq!(
            std::str::from_utf8(&request.body()).unwrap(),
            r#"{"model":"m","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false,"stream":true,"stream_options":{"include_usage":true},"tools":[],"chat_template_kwargs":{},"messages":[{"role":"system","content":"s"},{"role":"user","content":"u"}]}"#,
            "the body is the fields, the stream options, the header and the messages, in this order"
        );
        assert_eq!(
            request.body().len(),
            request.body().capacity(),
            "the body is allocated once at its exact size"
        );
    }

    /// A request of model `m` with `max_tokens` 64 and the tool list `tools`.
    fn request_listing(tools: Option<&str>) -> ChatRequest {
        let tools = tools.map(|tools| ToolSpecs::from_json(tools).unwrap());
        ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(tools.as_ref(), None),
            vec![
                WireMessage::system("s"),
                WireMessage::user(&[UserPart::Text("u")]),
            ],
            RequestFields {
                max_tokens: Some(Tokens::new(64)),
                ..RequestFields::model(ModelName::new("m"))
            },
        )
    }

    #[test]
    fn a_request_that_lists_a_tool_can_refuse_every_call_and_nothing_else_moves() {
        let listing = request_listing(Some(r#"[{"type":"function"}]"#));
        let refusing = listing.clone().without_calls();
        assert_eq!(
            std::str::from_utf8(&listing.body()).unwrap(),
            r#"{"model":"m","max_tokens":64,"stream":true,"stream_options":{"include_usage":true},"tools":[{"type":"function"}],"messages":[{"role":"system","content":"s"},{"role":"user","content":"u"}]}"#,
            "the request as it was"
        );
        assert_eq!(
            std::str::from_utf8(&refusing.body()).unwrap(),
            r#"{"model":"m","max_tokens":64,"tool_choice":"none","stream":true,"stream_options":{"include_usage":true},"tools":[{"type":"function"}],"messages":[{"role":"system","content":"s"},{"role":"user","content":"u"}]}"#,
            "tool_choice none stands among the request's own fields, after max_tokens, and no other byte moved"
        );
        assert_eq!(
            refusing.digest(),
            listing.digest(),
            "a field enters no digest, so the series the server cached is the same"
        );
    }

    #[test]
    fn a_request_that_lists_no_tool_is_returned_as_it_is() {
        for tools in [None, Some("[]"), Some("[ ]")] {
            let request = request_listing(tools);
            assert!(!request.header().lists_tools(), "{tools:?} lists no tool");
            let same = request.clone().without_calls();
            assert_eq!(
                same.body(),
                request.body(),
                "{tools:?}: OpenAI's chat protocol refuses tool_choice on a request with no tools, and there is no call to refuse"
            );
        }
    }

    #[test]
    fn raw_json_keeps_bytes_and_refuses_line_breaks_and_wrong_shapes() {
        let spaced = ToolSpecs::from_json(r#"[ {"b":1, "a":2} ]"#).unwrap();
        assert_eq!(
            spaced.as_json(),
            r#"[ {"b":1, "a":2} ]"#,
            "the host's bytes are kept, key order and spaces too"
        );
        assert_eq!(
            ToolSpecs::from_json("[\n]"),
            Err(WireError::LineBreak),
            "a line break would split the journal line"
        );
        assert_eq!(
            ToolSpecs::from_json("{}"),
            Err(WireError::NotAnArray { found: '{' }),
            "tool specs are a list"
        );
        assert_eq!(
            RenderSettings::from_json("[]"),
            Err(WireError::NotAnObject { found: '[' }),
            "render settings are an object"
        );
    }

    #[test]
    fn extra_fields_validate_names_refuse_reserved_and_budget_collisions() {
        for ok in [
            "output_lang",
            "cache",
            "timings_per_token",
            "response_format",
            "x-custom-1",
            &"a".repeat(64),
        ] {
            let field = ExtraField::new(ok).unwrap_or_else(|e| panic!("{ok:?} should pass: {e}"));
            assert_eq!(field.as_str(), ok, "extra field keeps exact spelling");
        }
        for bad in [
            "",
            "has space",
            "bad.dot",
            "a/b",
            "model",
            "max_tokens",
            "temperature",
            "tool_choice",
            "parallel_tool_calls",
            "reasoning_effort",
            "thinking",
            "reasoning_budget",
            "budget_field",
            "stream",
            "stream_options",
            "tools",
            "chat_template_kwargs",
            "messages",
            &"a".repeat(65),
        ] {
            let err = ExtraField::new(bad).unwrap_err();
            assert!(
                err.to_string().starts_with("bad_extra_field: ") && err.to_string().contains(" — "),
                "{bad:?}: error follows R3 format: {err}"
            );
        }

        // Colliding with a custom budget_field is refused explicitly.
        let with_custom_budget = RequestFields::model(ModelName::new("m")).reasoning(Reasoning {
            effort: None,
            thinking: None,
            budget: Some(ReasoningBudget::Tokens(1024)),
            budget_field: Some(BudgetField::new("reasoning_budget_tokens").unwrap()),
        });
        let err = with_custom_budget
            .with_extra(
                ExtraField::new("reasoning_budget_tokens").unwrap(),
                serde_json::json!(2048),
            )
            .unwrap_err();
        assert!(
            matches!(err, WireError::BadExtraField { ref given, .. } if given == "reasoning_budget_tokens"),
            "colliding with active budget_field is refused: {err}"
        );
    }

    #[test]
    fn extra_fields_write_deterministically_keep_digest_and_omit_when_empty() {
        let plain = RequestFields::model(ModelName::new("m"));
        let plain_line = serde_json::to_string(&plain).unwrap();
        assert!(
            !plain_line.contains("extra"),
            "empty extra map is omitted from journal lines: {plain_line}"
        );
        let back: RequestFields = serde_json::from_str(&plain_line).unwrap();
        assert_eq!(back, plain, "old journal lines without extra round-trip");

        let plain_req = ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(None, None),
            vec![WireMessage::user(&[UserPart::Text("hi")])],
            plain,
        );
        let fields = RequestFields::model(ModelName::new("m"))
            .with_extra(
                ExtraField::new("timings_per_token").unwrap(),
                serde_json::json!(true),
            )
            .unwrap()
            .with_extra(
                ExtraField::new("output_lang").unwrap(),
                serde_json::json!("ko"),
            )
            .unwrap()
            .with_extra(
                ExtraField::new("cache").unwrap(),
                serde_json::json!({"mode": "prefix", "ttl": 60}),
            )
            .unwrap()
            .with_extra(
                ExtraField::new("response_format").unwrap(),
                serde_json::json!({"type": "json_object"}),
            )
            .unwrap();
        let req = ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(None, None),
            vec![WireMessage::user(&[UserPart::Text("hi")])],
            fields.clone(),
        );
        assert_eq!(
            req.digest(),
            plain_req.digest(),
            "extra request fields never enter the prefix digest"
        );
        let body = req.body();
        assert_eq!(
            body.len(),
            body.capacity(),
            "request body is still allocated once at exact size with extra fields"
        );
        let body_text = std::str::from_utf8(&body).unwrap();
        assert_eq!(
            body_text,
            r#"{"model":"m","cache":{"mode":"prefix","ttl":60},"output_lang":"ko","response_format":{"type":"json_object"},"timings_per_token":true,"stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"user","content":"hi"}]}"#,
            "extra fields serialize in sorted key order after built-in fields and before stream"
        );
        let json_line = serde_json::to_string(&fields).unwrap();
        assert!(
            !json_line.contains('\n') && !json_line.contains('\r'),
            "journal line stays single-line compact JSON"
        );
        let round_trip: RequestFields = serde_json::from_str(&json_line).unwrap();
        assert_eq!(round_trip, fields, "extra fields round-trip in journal");

        // Deserializing an invalid extra field key from JSON is refused by ExtraField::new.
        let bad_json = r#"{"model":"m","extra":{"messages":[]}}"#;
        assert!(
            serde_json::from_str::<RequestFields>(bad_json).is_err(),
            "reserved key in journal extra map is refused on deserialize"
        );
    }
}
