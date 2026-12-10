//! `McpError`: every way starting an MCP server or calling one of its tools fails, by name (R3, design §12).
//!
//! Like [`ToolError`](crate::tools::ToolError), each variant has two texts: `Display` for a person
//! (`<name>: <what> — <next step>`, with the server's last stderr lines where they help), and
//! [`McpError::for_model`] for the model: one sentence with no stderr, no pid and no time in it, so the same failure is
//! the same bytes.

use std::fmt;
use std::io;

use thiserror::Error;

use super::listing::ToolPart;
use super::name::{McpToolName, ServerName};
use super::protocol::{Revision, STATELESS};
use super::rpc::Method;
use super::text::{Capped, ListedText};
use crate::tools::ToolName;
use crate::units::{Bytes, Millis};

/// How a server process stopped serving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerExit {
    /// It exited with this code.
    Code(i32),
    /// A signal ended it.
    Signal(i32),
    /// It closed its output and did not exit; tongs ended it.
    OutputClosed,
    /// It stopped reading its input; tongs ended it.
    InputClosed,
}

/// How a server that refused `initialize` showed that it speaks only revisions tongs does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unspoken {
    /// Its error named the revisions it speaks (`error.data.supported`, as received); none is one tongs speaks.
    Named(Vec<String>),
    /// It has no `initialize` (`-32601`, method not found): every revision before 2026-07-28 has the handshake, so
    /// the server speaks 2026-07-28 or later.
    NoHandshake,
}

impl fmt::Display for Unspoken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(revisions) => write!(f, "speaks only MCP {}", revisions.join(", ")),
            Self::NoHandshake => write!(
                f,
                "has no initialize, so it speaks MCP {STATELESS} or later, which drops the handshake"
            ),
        }
    }
}

impl fmt::Display for ServerExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(code) => write!(f, "exit code {code}"),
            Self::Signal(signal) => write!(f, "killed by signal {signal}"),
            Self::OutputClosed => f.write_str("it closed its output"),
            Self::InputClosed => f.write_str("it stopped reading its input"),
        }
    }
}

/// A failure of an MCP server or of a call to one of its tools.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum McpError {
    /// A server name outside the rule.
    #[error(
        "mcp_bad_server_name: {name:?} is not a server name — use 1 to 32 lowercase letters, digits and underscores"
    )]
    BadServerName {
        /// The text.
        name: String,
    },
    /// This platform cannot end a server's process tree yet.
    #[error(
        "unsupported: MCP servers cannot run on {platform} yet (ending a process tree needs a job object) — run tongs on Linux or macOS"
    )]
    Unsupported {
        /// The platform.
        platform: &'static str,
    },
    /// The server's program could not be started.
    #[error(
        "mcp_spawn_failed: {server}: {command} could not be started ({kind}) — check the server's command and that it is installed"
    )]
    Spawn {
        /// The server.
        server: ServerName,
        /// The program as configured.
        command: String,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
    /// The start (spawn, handshake, tool list) took longer than its limit; the server was ended.
    #[error(
        "mcp_start_timeout: {server} did not finish starting within {after} — check that it starts by hand, or raise its start timeout{}",
        stderr_note(.stderr)
    )]
    StartTimeout {
        /// The server.
        server: ServerName,
        /// The limit.
        after: Millis,
        /// The last bytes the server wrote to stderr.
        stderr: String,
    },
    /// The start was cancelled; the server was ended.
    #[error("mcp_start_cancelled: starting {server} was cancelled — nothing of it is left running")]
    StartCancelled {
        /// The server.
        server: ServerName,
    },
    /// The server broke the protocol (a line that is not JSON-RPC, a response to a request tongs never sent); it was
    /// ended.
    #[error(
        "mcp_protocol_error: {server} {detail} — the server must write only MCP messages to stdout; check its command and its log settings{}",
        stderr_note(.stderr)
    )]
    Protocol {
        /// The server.
        server: ServerName,
        /// What it sent, with the start of the offending text.
        detail: String,
        /// The last bytes the server wrote to stderr.
        stderr: String,
    },
    /// The server answered a protocol version tongs does not speak.
    #[error(
        "mcp_version_refused: {server} speaks MCP {version:?} and tongs speaks {} — update the server or tongs",
        Revision::list()
    )]
    VersionRefused {
        /// The server.
        server: ServerName,
        /// The version it answered, as received.
        version: String,
    },
    /// The server refused `initialize` in a way that shows it speaks only revisions tongs does not speak yet.
    #[error(
        "mcp_revision_unspoken: {server} {why}, and tongs does not speak that yet (it speaks {}) — use a release of the server that still speaks one of those",
        Revision::list()
    )]
    RevisionUnspoken {
        /// The server.
        server: ServerName,
        /// What showed it.
        why: Unspoken,
    },
    /// The server answered a request with a JSON-RPC error.
    #[error(
        "mcp_server_error: {server} refused {method} ({code}: {message}) — {}",
        refused_next_step(*method)
    )]
    ServerError {
        /// The server.
        server: ServerName,
        /// The request's method.
        method: Method,
        /// The error code, as received.
        code: i64,
        /// The error message, as received and capped like a tool result (a server's message is its own to write).
        message: Capped,
    },
    /// The server stopped; its tools fail with this on every later call.
    #[error(
        "mcp_server_exited: {server} stopped ({how}) — its tools cannot be used until tongs starts it again{}",
        stderr_note(.stderr)
    )]
    Exited {
        /// The server.
        server: ServerName,
        /// How it stopped.
        how: ServerExit,
        /// The last bytes the server wrote to stderr.
        stderr: String,
    },
    /// A call got no answer within its limit; it was cancelled at the server.
    #[error(
        "mcp_call_timeout: {tool} gave no answer within {after} — the call was cancelled; raise the server's call timeout if it needs longer"
    )]
    CallTimeout {
        /// The tool, as the model calls it.
        tool: ToolName,
        /// The limit.
        after: Millis,
    },
    /// The tool ran and reported an error (`isError`).
    #[error("mcp_tool_error: {tool} reported an error: {text} — read it and change the call")]
    ToolFailed {
        /// The tool, as the model calls it.
        tool: ToolName,
        /// The server's text, capped like any output.
        text: Capped,
    },
    /// A listed tool whose name cannot be registered: `mcp__<server>__<tool>` is not a tool name. The tool is skipped
    /// ([`Skipped`](super::Skipped)), never renamed. The name failed its check, so it is text, and only its head.
    #[error(
        "mcp_bad_tool_name: {server} lists the tool {:?}, and mcp__{server}__{tool} is not a tool name — the tool is skipped; a tool name takes lowercase letters, digits and underscores, 64 bytes in all",
        .tool.as_str()
    )]
    BadToolName {
        /// The server.
        server: ServerName,
        /// The tool's name as listed (its head, when long).
        tool: ListedText,
    },
    /// A listed tool has a description or an input schema over its limit. The tool is skipped
    /// ([`Skipped`](super::Skipped)), the rest of the list is registered.
    #[error(
        "mcp_tool_too_large: {server} lists the tool {tool} with a {part} of {bytes}, over the {} tongs sends with every request — the tool is skipped; ask the server's authors to shorten it",
        .part.limit()
    )]
    ToolTooLarge {
        /// The server.
        server: ServerName,
        /// The tool.
        tool: McpToolName,
        /// The part over its limit.
        part: ToolPart,
        /// The part's size.
        bytes: Bytes,
    },
    /// The server listed more tools than tongs registers from one server; the start failed and the server was ended.
    #[error(
        "mcp_too_many_tools: {server} lists more than {limit} tools — a model cannot choose among that many, and tongs does not register a shortened list; give the server a smaller tool set"
    )]
    TooManyTools {
        /// The server.
        server: ServerName,
        /// The most tools tongs registers from one server.
        limit: usize,
    },
    /// The server answered a call with a result tongs cannot read.
    #[error(
        "mcp_bad_result: {tool} answered with a result that is not an MCP tool result ({detail}) — report it to the server's authors"
    )]
    BadResult {
        /// The tool, as the model calls it.
        tool: ToolName,
        /// What is wrong, as the parser found it, capped like a tool result (the parser quotes what it met).
        detail: Capped,
    },
    /// The host shut the server down.
    #[error(
        "mcp_closed: {server} was shut down — its tools cannot be used any more in this session"
    )]
    Closed {
        /// The server.
        server: ServerName,
    },
}

/// What to do about a refused request: a refused start is the server's (a refusal that shows another revision is
/// [`McpError::RevisionUnspoken`] instead); a refused call is the call's own fault.
fn refused_next_step(method: Method) -> String {
    match method {
        Method::ToolsCall => "check the call against the tool's schema".to_owned(),
        Method::Initialize | Method::ToolsList => format!(
            "check that the server speaks MCP {} and starts by hand",
            Revision::list()
        ),
    }
}

/// The tail of a server's stderr, as a person reads it after the next step; nothing when the server wrote none.
fn stderr_note(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!("; its stderr ends with: {stderr}")
    }
}

impl McpError {
    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::BadServerName { .. } => "mcp_bad_server_name",
            Self::Unsupported { .. } => "unsupported",
            Self::Spawn { .. } => "mcp_spawn_failed",
            Self::StartTimeout { .. } => "mcp_start_timeout",
            Self::StartCancelled { .. } => "mcp_start_cancelled",
            Self::Protocol { .. } => "mcp_protocol_error",
            Self::VersionRefused { .. } => "mcp_version_refused",
            Self::RevisionUnspoken { .. } => "mcp_revision_unspoken",
            Self::ServerError { .. } => "mcp_server_error",
            Self::Exited { .. } => "mcp_server_exited",
            Self::CallTimeout { .. } => "mcp_call_timeout",
            Self::ToolFailed { .. } => "mcp_tool_error",
            Self::BadToolName { .. } => "mcp_bad_tool_name",
            Self::ToolTooLarge { .. } => "mcp_tool_too_large",
            Self::TooManyTools { .. } => "mcp_too_many_tools",
            Self::BadResult { .. } => "mcp_bad_result",
            Self::Closed { .. } => "mcp_closed",
        }
    }

    /// The text the model reads: what happened and what to do next, the same bytes for the same failure.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::BadServerName { .. }
            | Self::Unsupported { .. }
            | Self::Spawn { .. }
            | Self::StartTimeout { .. }
            | Self::StartCancelled { .. }
            | Self::VersionRefused { .. }
            | Self::RevisionUnspoken { .. }
            | Self::TooManyTools { .. } => {
                format!("{name}: this tool's server could not be started; do without this tool.")
            }
            Self::Protocol { server, .. } => format!(
                "{name}: the MCP server {server} sent something that is not MCP and was stopped; its tools cannot be used in this session."
            ),
            Self::ServerError { code, message, .. } => format!(
                "{name}: the server refused the call ({code}: {message}); check the arguments against the tool's schema."
            ),
            Self::Exited { server, .. } => format!(
                "{name}: the MCP server {server} has stopped; its tools cannot be used in this session."
            ),
            Self::CallTimeout { tool, after } => format!(
                "{name}: {tool} gave no answer within {after} and was cancelled; try once more or do without it."
            ),
            Self::ToolFailed { tool, text } => format!("{name}: {tool} reported an error: {text}"),
            Self::BadToolName { server, tool } => format!(
                "{name}: the tool {:?} of MCP server {server} has a name tongs cannot register; do without it.",
                tool.as_str()
            ),
            Self::ToolTooLarge {
                server, tool, part, ..
            } => format!(
                "{name}: the tool {tool} of MCP server {server} has a {part} too large for tongs to offer; do without it."
            ),
            Self::BadResult { tool, .. } => format!(
                "{name}: {tool} answered with a result that cannot be read; do without this tool."
            ),
            Self::Closed { server } => format!(
                "{name}: the MCP server {server} was shut down; its tools cannot be used any more."
            ),
        }
    }
}
