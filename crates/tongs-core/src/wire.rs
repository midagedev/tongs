mod arguments;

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
use crate::ids::CacheKey;
use crate::image::SentImage;
use crate::units::Tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireVersion(u32);

impl WireVersion {
    pub const V1: Self = Self(1);
    pub const CURRENT: Self = Self::V1;

    #[must_use]
    pub const fn new(version: u32) -> Self {
        Self(version)
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefixMove {
    pub version: WireVersion,
    pub reason: &'static str,
}

pub const PREFIX_MOVES: &[PrefixMove] = &[PrefixMove {
    version: WireVersion::V1,
    reason: "the first wire: message keys role, content, reasoning_content, tool_calls, tool_call_id; consecutive user \
             renders joined by a blank line; a user run that holds an image is an array of text and image_url parts \
             (a tool message never holds one, an addition that moves no byte of a text-only request); a call's arguments \
             that are no JSON object are closed, cut to what can be read, or {} (since 2026-12-31: it moves only a session that holds such a call)",
}];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningRule {
    #[default]
    Send,
    Drop,
}

impl ReasoningRule {
    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        match word {
            "send" => Some(Self::Send),
            "drop" => Some(Self::Drop),
            _ => None,
        }
    }

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Drop => "drop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReasoningEffort {
    #[serde(rename = "low")]
    Low,
    #[serde(rename = "medium")]
    Medium,
    #[serde(rename = "high")]
    High,
    #[serde(rename = "xhigh")]
    Xhigh,
    #[serde(rename = "max")]
    Max,
}

impl ReasoningEffort {
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::Xhigh, Self::Max];

    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.word() == word)
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Thinking {
    #[serde(rename = "disabled")]
    Disabled,
}

const LEAST_REASONING: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReasoningBudget {
    Unbounded,
    Tokens(u32),
}

impl ReasoningBudget {
    #[must_use]
    pub fn from_wire(value: i64) -> Option<Self> {
        if value == -1 {
            return Some(Self::Unbounded);
        }
        u32::try_from(value).ok().map(Self::Tokens)
    }

    #[must_use]
    pub fn wire(self) -> i64 {
        match self {
            Self::Unbounded => -1,
            Self::Tokens(tokens) => i64::from(tokens),
        }
    }
}

impl fmt::Display for ReasoningBudget {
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BudgetField(String);

pub const OWNED_FIELDS: [&str; 13] = [
    "model",
    "max_tokens",
    "temperature",
    "tool_choice",
    "parallel_tool_calls",
    "reasoning_effort",
    "thinking",
    "reasoning_budget",
    "stream",
    "stream_options",
    "tools",
    "chat_template_kwargs",
    "messages",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraFault {
    NotAName,
    Owned,
    BudgetField,
    ExtraField,
}

impl fmt::Display for ExtraFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAName => "is not a valid extra request field name",
            Self::Owned => "names a reserved request field",
            Self::BudgetField => "collides with the active budget_field",
            Self::ExtraField => "collides with an extra request field",
        })
    }
}

impl BudgetField {
    pub const DEFAULT: &'static str = "reasoning_budget";

    #[must_use]
    pub fn name_or_default(field: Option<&Self>) -> &str {
        field.map_or(Self::DEFAULT, Self::as_str)
    }

    const MAX_LEN: usize = 64;

    pub fn new(name: &str) -> Result<Self, WireError> {
        let valid_name = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        };
        if name.len() > Self::MAX_LEN || !name.split('.').all(valid_name) {
            return Err(WireError::BadBudgetField {
                given: name.to_owned(),
                why: "is not a valid budget field name",
            });
        }
        let field = Self(name.to_owned());
        if field.top() != Self::DEFAULT && OWNED_FIELDS.contains(&field.top()) {
            return Err(WireError::BadBudgetField {
                given: name.to_owned(),
                why: "names a reserved request field",
            });
        }
        Ok(field)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn top(&self) -> &str {
        top_name(&self.0)
    }

    #[must_use]
    pub fn is_default(&self) -> bool {
        self.0 == Self::DEFAULT
    }
}

fn top_name(path: &str) -> &str {
    path.split_once('.').map_or(path, |(top, _)| top)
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

#[expect(
    clippy::ref_option,
    reason = "serde's `skip_serializing_if` passes a reference to the field type"
)]
fn is_default_budget_field(field: &Option<BudgetField>) -> bool {
    field.as_ref().is_none_or(BudgetField::is_default)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExtraField(String);

impl ExtraField {
    const MAX_LEN: usize = 64;

    pub fn new(name: &str) -> Result<Self, WireError> {
        let len = name.chars().count();
        let valid_chars = name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if len == 0 || len > Self::MAX_LEN || !valid_chars {
            return Err(WireError::BadExtraField {
                given: name.to_owned(),
                why: ExtraFault::NotAName,
            });
        }
        if OWNED_FIELDS.contains(&name) {
            return Err(WireError::BadExtraField {
                given: name.to_owned(),
                why: ExtraFault::Owned,
            });
        }
        Ok(Self(name.to_owned()))
    }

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

pub type ExtraFields = BTreeMap<ExtraField, serde_json::Value>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reasoning {
    pub effort: Option<ReasoningEffort>,
    pub thinking: Option<Thinking>,
    pub budget: Option<ReasoningBudget>,
    pub budget_field: Option<BudgetField>,
}

impl Reasoning {
    #[must_use]
    pub fn budget_field_name(&self) -> &str {
        BudgetField::name_or_default(self.budget_field.as_ref())
    }

    #[must_use]
    pub fn with_budget_field(mut self, field: Option<BudgetField>) -> Self {
        self.budget_field = self
            .budget
            .and_then(|_| field.filter(|name| !name.is_default()));
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireProfile {
    pub version: WireVersion,
    pub reasoning: ReasoningRule,
}

impl Default for WireVersion {
    fn default() -> Self {
        Self::CURRENT
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum WireError {
    #[error("not_json: {detail} — pass the value as JSON text, or build it with serde")]
    NotJson { detail: String },
    #[error(
        "not_an_array: tool specs are `{found}`, not a JSON array — pass the list of tool specs"
    )]
    NotAnArray { found: char },
    #[error(
        "not_an_object: render settings are `{found}`, not a JSON object — pass the `chat_template_kwargs` object"
    )]
    NotAnObject { found: char },
    #[error(
        "line_break: the JSON text holds a line break — pass it compact (serde_json::to_string writes it so)"
    )]
    LineBreak,
    #[error(
        "not_finite: temperature {value} is not a finite number — pass a finite temperature or none"
    )]
    NotFinite { value: f64 },
    #[error(
        "bad_budget_field: `{given}` {why} — pass names of ASCII letters, digits, `_` or `-`, 1 to 64 characters in all, with a `.` between two where the field is inside an object, and no reserved request field first"
    )]
    BadBudgetField { given: String, why: &'static str },
    #[error(
        "bad_extra_field: `{given}` {why} — pass 1 to 64 ASCII letters, digits, `_` or `-`, not a reserved or active budget request field"
    )]
    BadExtraField { given: String, why: ExtraFault },
}

fn raw_json(text: &str) -> Result<Box<RawValue>, WireError> {
    if text.contains(['\n', '\r']) {
        return Err(WireError::LineBreak);
    }
    RawValue::from_string(text.to_owned()).map_err(|error| WireError::NotJson {
        detail: error.to_string(),
    })
}

fn first_char(raw: &RawValue) -> char {
    raw.get().chars().next().unwrap_or(' ')
}

macro_rules! raw_json_type {
    ($(#[$doc:meta])* $name:ident, $open:literal, $error:ident) => {
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(Box<RawValue>);

        impl $name {
            pub fn new<T: Serialize + ?Sized>(value: &T) -> Result<Self, WireError> {
                let raw = serde_json::value::to_raw_value(value).map_err(|error| WireError::NotJson {
                    detail: error.to_string(),
                })?;
                Self::checked(raw)
            }

            pub fn from_json(text: &str) -> Result<Self, WireError> {
                Self::checked(raw_json(text)?)
            }

            #[must_use]
            pub fn as_json(&self) -> &str {
                self.0.get()
            }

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

raw_json_type!(ToolSpecs, '[', NotAnArray);

raw_json_type!(RenderSettings, '{', NotAnObject);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireHeader {
    bytes: Arc<[u8]>,
    lists_tools: bool,
}

impl WireHeader {
    #[must_use]
    pub fn new(tools: Option<&ToolSpecs>, settings: Option<&RenderSettings>) -> Self {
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

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[must_use]
    pub const fn lists_tools(&self) -> bool {
        self.lists_tools
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct WireMessage(Arc<[u8]>);

impl WireMessage {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn system(text: &str) -> Self {
        let mut out = open("system", text.len());
        write_json_str(&mut out, text);
        close(out)
    }

    pub(crate) fn user(parts: &[UserPart<'_>]) -> Self {
        if parts.iter().all(UserPart::is_text) {
            Self::user_text(parts)
        } else {
            Self::user_array(parts)
        }
    }

    fn user_text(parts: &[UserPart<'_>]) -> Self {
        let mut out = open("user", parts.iter().map(UserPart::size).sum::<usize>() + 2);
        out.push(b'"');
        write_text_run(&mut out, parts);
        out.push(b'"');
        close(out)
    }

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
                write_json_str(&mut out, &arguments::sent(&call.arguments));
                out.extend_from_slice(b"}}");
            }
            out.push(b']');
        }
        close(out)
    }

    pub(crate) fn tool(call: &CallId, result: &ToolResult) -> Self {
        let content = tool_content(result);
        let mut out = open("tool", content.len() + call.as_str().len() + 20);
        write_json_str(&mut out, &content);
        out.extend_from_slice(b",\"tool_call_id\":");
        write_json_str(&mut out, call.as_str());
        close(out)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum UserPart<'a> {
    Text(&'a str),
    Image(&'a SentImage),
}

impl UserPart<'_> {
    const fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    fn size(&self) -> usize {
        match self {
            Self::Text(text) => text.len() + 2,
            Self::Image(image) => image.data_url_len() + 48,
        }
    }
}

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

fn open(role: &str, size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size + 40);
    out.extend_from_slice(b"{\"role\":");
    write_json_str(&mut out, role);
    out.extend_from_slice(b",\"content\":");
    out
}

fn close(mut out: Vec<u8>) -> WireMessage {
    out.push(b'}');
    WireMessage(Arc::from(out))
}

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

pub fn write_json_str(out: &mut Vec<u8>, text: &str) {
    out.reserve(text.len() + 2);
    out.push(b'"');
    escape_into(out, text);
    out.push(b'"');
}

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

#[derive(Clone, Copy, Debug)]
pub struct Temperature(f64);

impl Temperature {
    pub fn new(value: f64) -> Result<Self, WireError> {
        if value.is_finite() {
            Ok(Self(value))
        } else {
            Err(WireError::NotFinite { value })
        }
    }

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Function(ToolName),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestFields {
    pub model: ModelName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Temperature>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Thinking>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_budget: Option<ReasoningBudget>,
    #[serde(default, skip_serializing_if = "is_default_budget_field")]
    pub budget_field: Option<BudgetField>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    extra: BTreeMap<ExtraField, serde_json::Value>,
}

impl RequestFields {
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

    // PIN(2026-12-14): the budget of tongs' lowest effort pair (`low`, 1024: `effort.rs` in tongs-cli, one measured model). A
    // summary needs little thought [d]; one sent with the session's budget (4096) ran 32,768 tokens to its length limit before
    // its retry (#36). Only the budget is lowered: an effort level can be part of the chat template's head (a system line the
    // template writes), and changing it there would make the engine read the whole conversation again instead of its cached
    // prefix.
    #[must_use]
    pub fn with_least_reasoning(mut self) -> Self {
        if let Some(budget) = self.reasoning_budget {
            let least = match budget {
                ReasoningBudget::Unbounded => LEAST_REASONING,
                ReasoningBudget::Tokens(tokens) => tokens.min(LEAST_REASONING),
            };
            self.reasoning_budget = Some(ReasoningBudget::Tokens(least));
        }
        self
    }

    // WHY: a request that asks for no budget has no field an extra one can stand in the place of, so this cannot fail.
    #[must_use]
    pub fn model_with_extras(model: ModelName, extra: ExtraFields) -> Self {
        Self {
            extra,
            ..Self::model(model)
        }
    }

    pub fn with_extra(
        mut self,
        name: ExtraField,
        value: serde_json::Value,
    ) -> Result<Self, WireError> {
        self.check_extra_collision(&name)?;
        self.extra.insert(name, value);
        Ok(self)
    }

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

    #[must_use]
    pub const fn extra_fields(&self) -> &BTreeMap<ExtraField, serde_json::Value> {
        &self.extra
    }

    fn check_extra_collision(&self, name: &ExtraField) -> Result<(), WireError> {
        let collides = self
            .budget_field
            .as_ref()
            .is_some_and(|field| field.top() == name.as_str())
            || (self.reasoning_budget.is_some() && name.as_str() == self.budget_top());
        if collides {
            return Err(WireError::BadExtraField {
                given: name.as_str().to_owned(),
                why: ExtraFault::BudgetField,
            });
        }
        Ok(())
    }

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

    pub fn try_reasoning(self, reasoning: Reasoning) -> Result<Self, WireError> {
        if reasoning.budget.is_some() {
            let budget_name = top_name(reasoning.budget_field_name());
            if self.extra.keys().any(|name| name.as_str() == budget_name) {
                return Err(WireError::BadExtraField {
                    given: budget_name.to_owned(),
                    why: ExtraFault::ExtraField,
                });
            }
        }
        Ok(self.reasoning(reasoning))
    }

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

    #[must_use]
    pub fn budget_field_name(&self) -> &str {
        BudgetField::name_or_default(self.budget_field.as_ref())
    }

    fn budget_top(&self) -> &str {
        top_name(self.budget_field_name())
    }

    pub(crate) fn extra_value_digest(value: &serde_json::Value) -> PrefixDigest {
        let mut out = Vec::new();
        write_json_value(&mut out, value);
        PrefixDigest::of_bytes(b"tongs-extra", &out)
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"\"model\":");
        write_json_str(out, self.model.as_str());
        if let Some(max_tokens) = self.max_tokens {
            out.extend_from_slice(b",\"max_tokens\":");
            out.extend_from_slice(max_tokens.get().to_string().as_bytes());
        }
        if let Some(temperature) = self.temperature {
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
            let mut nested = 0;
            for (depth, name) in self.budget_field_name().split('.').enumerate() {
                if depth > 0 {
                    out.push(b'{');
                    nested = depth;
                }
                write_json_str(out, name);
                out.push(b':');
            }
            out.extend_from_slice(budget.wire().to_string().as_bytes());
            out.extend(std::iter::repeat_n(b'}', nested));
        }
        for (name, value) in &self.extra {
            out.push(b',');
            write_json_str(out, name.as_str());
            out.push(b':');
            write_json_value(out, value);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRequest {
    header: WireHeader,
    messages: Vec<WireMessage>,
    fields: RequestFields,
    digest: PrefixDigest,
    cache_key: Option<CacheKey>,
}

const STREAM: &[u8] = b",\"stream\":true,\"stream_options\":{\"include_usage\":true}";
const CACHE_KEY: &[u8] = b",\"cache_key\":\"";

// PIN(2027-01-01): design value: 4,096 bytes of text, some 1,000 tokens, for an image, whose base64 is no measure of its tokens.
const IMAGE_WEIGHT: usize = 4_096;

fn weight_of(message: &[u8]) -> usize {
    let text = std::str::from_utf8(message).unwrap_or_default();
    text.split(r#""image_url":{"url":"data:"#)
        .skip(1)
        .map(|after| after.find('"').unwrap_or(after.len()))
        .fold(message.len(), |weight, data| {
            weight
                .saturating_sub(data)
                .saturating_add(data.min(IMAGE_WEIGHT))
        })
}

impl ChatRequest {
    pub(crate) fn head_weight(&self) -> usize {
        let system = self
            .messages
            .first()
            .map(WireMessage::as_bytes)
            .filter(|first| first.starts_with(br#"{"role":"system""#));
        self.header
            .as_bytes()
            .len()
            .saturating_add(system.map_or(0, <[u8]>::len))
    }

    pub(crate) fn weight(&self) -> usize {
        let messages = self.messages.iter().map(WireMessage::as_bytes);
        messages
            .map(weight_of)
            .fold(self.header.as_bytes().len(), usize::saturating_add)
    }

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
            cache_key: None,
        }
    }

    #[must_use]
    pub fn with_fields(self, fields: RequestFields) -> Self {
        Self { fields, ..self }
    }

    #[must_use]
    pub fn with_cache_key(self, key: CacheKey) -> Self {
        Self {
            cache_key: Some(key),
            ..self
        }
    }

    #[must_use]
    pub const fn cache_key(&self) -> Option<CacheKey> {
        self.cache_key
    }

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
            cache_key,
        } = self;
        let fields = RequestFields {
            tool_choice: Some(ToolChoice::None),
            ..fields
        };
        Self {
            cache_key,
            ..Self::from_parts(header, messages, fields, digest)
        }
    }

    #[must_use]
    pub fn header(&self) -> &WireHeader {
        &self.header
    }

    #[must_use]
    pub fn messages(&self) -> &[WireMessage] {
        &self.messages
    }

    #[must_use]
    pub fn fields(&self) -> &RequestFields {
        &self.fields
    }

    #[must_use]
    pub fn digest(&self) -> PrefixDigest {
        self.digest
    }

    #[must_use]
    pub fn body(&self) -> Vec<u8> {
        self.body_with(self.cache_key)
    }

    #[must_use]
    pub fn body_without_cache_key(&self) -> Vec<u8> {
        self.body_with(None)
    }

    fn body_with(&self, cache_key: Option<CacheKey>) -> Vec<u8> {
        let mut fields = Vec::with_capacity(self.fields.model.as_str().len() + 96);
        self.fields.write(&mut fields);
        let hosts_own = self
            .fields
            .extra
            .keys()
            .any(|name| name.as_str() == "cache_key");
        if let Some(key) = cache_key.filter(|_| !hosts_own) {
            fields.extend_from_slice(CACHE_KEY);
            fields.extend_from_slice(key.to_string().as_bytes());
            fields.push(b'"');
        }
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
    fn a_dotted_budget_field_is_written_as_nested_objects_and_reads_back_from_the_journal() {
        let nested = BudgetField::new("reasoning.max_tokens").unwrap();
        assert_eq!(nested.top(), "reasoning");
        assert_eq!(BudgetField::default().top(), "reasoning_budget");
        let fields = RequestFields::model(ModelName::new("m")).reasoning(Reasoning {
            budget: Some(ReasoningBudget::Tokens(4096)),
            budget_field: Some(nested.clone()),
            ..Reasoning::default()
        });
        let body = |fields: RequestFields| {
            String::from_utf8(
                ChatRequest::new(
                    WireVersion::V1,
                    WireHeader::new(None, None),
                    vec![WireMessage::user(&[UserPart::Text("u")])],
                    fields,
                )
                .body(),
            )
            .unwrap()
        };
        assert_eq!(
            body(fields.clone()),
            r#"{"model":"m","reasoning":{"max_tokens":4096},"stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"user","content":"u"}]}"#,
            "one object a name after the first, where the plain field stood"
        );
        let deeper = RequestFields::model(ModelName::new("m")).reasoning(Reasoning {
            budget: Some(ReasoningBudget::Unbounded),
            budget_field: Some(BudgetField::new("a.b.c").unwrap()),
            ..Reasoning::default()
        });
        assert!(
            body(deeper).contains(r#","a":{"b":{"c":-1}},"stream""#),
            "each further name nests once more"
        );
        let line = serde_json::to_string(&fields).unwrap();
        assert_eq!(
            line,
            r#"{"model":"m","reasoning_budget":4096,"budget_field":"reasoning.max_tokens"}"#
        );
        let back: RequestFields = serde_json::from_str(&line).unwrap();
        assert_eq!(back.reasoning_of().budget_field, Some(nested));
        for bad in [".", "a.", ".a", "a..b", "model.x", "messages.0", "a b.c"] {
            assert!(
                BudgetField::new(bad).is_err(),
                "{bad:?} is no path of field names"
            );
        }
        let err = fields
            .clone()
            .with_extra(ExtraField::new("reasoning").unwrap(), serde_json::json!({}))
            .unwrap_err();
        assert!(
            matches!(err, WireError::BadExtraField { ref given, .. } if given == "reasoning"),
            "an extra field named as the object the budget is written in is refused: {err}"
        );
        let err = RequestFields::model(ModelName::new("m"))
            .with_extra(ExtraField::new("reasoning").unwrap(), serde_json::json!({}))
            .unwrap()
            .try_reasoning(fields.reasoning_of())
            .unwrap_err();
        assert!(
            matches!(err, WireError::BadExtraField { ref given, .. } if given == "reasoning"),
            "and so is the budget where the extra field came first: {err}"
        );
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
            "budget_field",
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
    fn extra_fields_given_with_the_model_are_the_ones_the_checked_way_sets_and_a_budget_after_them_is_checked()
     {
        let mut extra = ExtraFields::new();
        extra.insert(ExtraField::new("reasoning").unwrap(), serde_json::json!({}));
        let fields = RequestFields::model_with_extras(ModelName::new("m"), extra.clone());
        assert_eq!(
            fields,
            RequestFields::model(ModelName::new("m"))
                .replace_extras(extra)
                .unwrap()
        );
        let err = fields
            .try_reasoning(Reasoning {
                budget: Some(ReasoningBudget::Tokens(1)),
                budget_field: Some(BudgetField::new("reasoning.max_tokens").unwrap()),
                ..Reasoning::default()
            })
            .unwrap_err();
        assert!(
            matches!(
                err,
                WireError::BadExtraField {
                    why: ExtraFault::ExtraField,
                    ..
                }
            ),
            "{err}"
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

        let bad_json = r#"{"model":"m","extra":{"messages":[]}}"#;
        assert!(
            serde_json::from_str::<RequestFields>(bad_json).is_err(),
            "reserved key in journal extra map is refused on deserialize"
        );
    }

    #[test]
    fn a_cache_key_is_written_after_the_fields_and_before_stream_in_no_digest_and_not_to_the_count()
    {
        let key = CacheKey::from_bytes([0xab; 16]);
        let fields = RequestFields::model(ModelName::new("m"))
            .with_extra(
                ExtraField::new("output_lang").unwrap(),
                serde_json::json!("ko"),
            )
            .unwrap();
        let plain = ChatRequest::new(
            WireVersion::V1,
            WireHeader::new(None, None),
            vec![WireMessage::user(&[UserPart::Text("hi")])],
            fields,
        );
        let keyed = plain.clone().with_cache_key(key);
        assert_eq!(keyed.digest(), plain.digest(), "the key is in no digest");
        let body = keyed.body();
        assert_eq!(
            body.len(),
            body.capacity(),
            "still one allocation of the exact size"
        );
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            r#"{"model":"m","output_lang":"ko","cache_key":"abababababababababababababababab","stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"user","content":"hi"}]}"#,
        );
        assert_eq!(
            keyed.body_without_cache_key(),
            plain.body(),
            "the count route gets the bytes of a request without the key"
        );
        assert_eq!(
            keyed.without_calls().cache_key(),
            Some(key),
            "an answer-only request keeps the key"
        );
        let hosts = RequestFields::model(ModelName::new("m"))
            .with_extra(
                ExtraField::new("cache_key").unwrap(),
                serde_json::json!("mine"),
            )
            .unwrap();
        let body = plain.with_fields(hosts).with_cache_key(key).body();
        let text = std::str::from_utf8(&body).unwrap();
        assert_eq!(
            text.matches("cache_key").count(),
            1,
            "a host's own `cache_key` field is sent alone, never twice: {text}"
        );
    }
}
