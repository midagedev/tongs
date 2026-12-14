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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerExit {
    Code(i32),
    Signal(i32),
    OutputClosed,
    InputClosed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unspoken {
    Named(Vec<String>),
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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum McpError {
    #[error(
        "mcp_bad_server_name: {name:?} is not a server name — use 1 to 32 lowercase letters, digits and underscores"
    )]
    BadServerName { name: String },
    #[error(
        "unsupported: MCP servers cannot run on {platform} yet (ending a process tree needs a job object) — run tongs on Linux or macOS"
    )]
    Unsupported { platform: &'static str },
    #[error(
        "mcp_spawn_failed: {server}: {command} could not be started ({kind}) — check the server's command and that it is installed"
    )]
    Spawn {
        server: ServerName,
        command: String,
        kind: io::ErrorKind,
    },
    #[error(
        "mcp_start_timeout: {server} did not finish starting within {after} — check that it starts by hand, or raise its start timeout{}",
        stderr_note(.stderr)
    )]
    StartTimeout {
        server: ServerName,
        after: Millis,
        stderr: String,
    },
    #[error("mcp_start_cancelled: starting {server} was cancelled — nothing of it is left running")]
    StartCancelled { server: ServerName },
    #[error(
        "mcp_protocol_error: {server} {detail} — the server must write only MCP messages to stdout; check its command and its log settings{}",
        stderr_note(.stderr)
    )]
    Protocol {
        server: ServerName,
        detail: String,
        stderr: String,
    },
    #[error(
        "mcp_version_refused: {server} speaks MCP {version:?} and tongs speaks {} — update the server or tongs",
        Revision::list()
    )]
    VersionRefused { server: ServerName, version: String },
    #[error(
        "mcp_revision_unspoken: {server} {why}, and tongs does not speak that yet (it speaks {}) — use a release of the server that still speaks one of those",
        Revision::list()
    )]
    RevisionUnspoken { server: ServerName, why: Unspoken },
    #[error(
        "mcp_server_error: {server} refused {method} ({code}: {message}) — {}",
        refused_next_step(*method)
    )]
    ServerError {
        server: ServerName,
        method: Method,
        code: i64,
        message: Capped,
    },
    #[error(
        "mcp_server_exited: {server} stopped ({how}) — its tools cannot be used until tongs starts it again{}",
        stderr_note(.stderr)
    )]
    Exited {
        server: ServerName,
        how: ServerExit,
        stderr: String,
    },
    #[error(
        "mcp_call_timeout: {tool} gave no answer within {after} — the call was cancelled; raise the server's call timeout if it needs longer"
    )]
    CallTimeout { tool: ToolName, after: Millis },
    #[error("mcp_tool_error: {tool} reported an error: {text} — read it and change the call")]
    ToolFailed { tool: ToolName, text: Capped },
    #[error(
        "mcp_bad_tool_name: {server} lists the tool {:?}, and mcp__{server}__{tool} is not a tool name — the tool is skipped; a tool name takes lowercase letters, digits and underscores, 64 bytes in all",
        .tool.as_str()
    )]
    BadToolName {
        server: ServerName,
        tool: ListedText,
    },
    #[error(
        "mcp_tool_too_large: {server} lists the tool {tool} with a {part} of {bytes}, over the {} tongs sends with every request — the tool is skipped; ask the server's authors to shorten it",
        .part.limit()
    )]
    ToolTooLarge {
        server: ServerName,
        tool: McpToolName,
        part: ToolPart,
        bytes: Bytes,
    },
    #[error(
        "mcp_too_many_tools: {server} lists more than {limit} tools — a model cannot choose among that many, and tongs does not register a shortened list; give the server a smaller tool set"
    )]
    TooManyTools { server: ServerName, limit: usize },
    #[error(
        "mcp_bad_result: {tool} answered with a result that is not an MCP tool result ({detail}) — report it to the server's authors"
    )]
    BadResult { tool: ToolName, detail: Capped },
    #[error(
        "mcp_closed: {server} was shut down — its tools cannot be used any more in this session"
    )]
    Closed { server: ServerName },
}

fn refused_next_step(method: Method) -> String {
    match method {
        Method::ToolsCall => "check the call against the tool's schema".to_owned(),
        Method::Initialize | Method::ToolsList => format!(
            "check that the server speaks MCP {} and starts by hand",
            Revision::list()
        ),
    }
}

fn stderr_note(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!("; its stderr ends with: {stderr}")
    }
}

impl McpError {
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
