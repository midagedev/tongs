//! `McpServer`: the host's handle on one connected server: its tools, what was skipped and why, its counters, and its
//! shutdown.

use std::sync::Arc;
use std::time::Duration;

use super::name::{self, McpToolName, ServerName};
use super::protocol::{Listed, McpStats, Ready, RemoteTool, Revision, ServerInfo, ServerState};
use super::spec::ServerSpec;
use super::tool::McpTool;
use crate::tools::{Tool, ToolError, ToolName, ToolSpec};

/// How long a server has to exit at each step of [`McpServer::shutdown`].
// PIN(2026-12-10): design value, MCP's stdio shutdown ("a reasonable time"); the shell tool gives a terminated group the
// same two seconds (design §7.5).
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// A tool the server listed that tongs did not register, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The tool's name as the server sent it.
    pub tool: String,
    /// Why: [`McpError::BadToolName`](super::McpError::BadToolName) when `mcp__<server>__<tool>` is not a tool name (a capital, a `-`, a `.`, or
    /// over 64 bytes; never renamed into one), [`ToolError::BadSchema`] when its `inputSchema` is unusable,
    /// [`ToolError::DuplicateTool`] when the server listed the name twice.
    pub error: ToolError,
}

/// A connected MCP server.
///
/// Its tools hold the connection: the server process lives while this handle or any of its tools does, and its whole
/// process group is killed when the last of them is dropped. [`shutdown`](Self::shutdown) ends it gracefully first.
pub struct McpServer {
    name: ServerName,
    revision: Revision,
    info: Option<ServerInfo>,
    tools: Vec<Arc<dyn Tool>>,
    skipped: Vec<Skipped>,
    ready: Ready,
}

impl McpServer {
    /// The handle over a listed server: each listed tool becomes a [`Tool`] or a [`Skipped`], in the server's
    /// order.
    pub(super) fn new(spec: &ServerSpec, listed: Listed) -> Self {
        let Listed {
            ready,
            revision,
            info,
            tools: remote,
        } = listed;
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let mut skipped = Vec::new();
        let mut names: Vec<ToolName> = Vec::new();
        for listed in remote {
            match tool_spec(spec.name(), &listed, &names) {
                Ok((tool_spec, own)) => {
                    names.push(tool_spec.name().clone());
                    tools.push(Arc::new(McpTool::new(
                        tool_spec,
                        own,
                        ready.clone(),
                        spec.call_timeout(),
                        spec.output_cap(),
                    )));
                }
                Err(error) => skipped.push(Skipped {
                    tool: listed.name.into_string(),
                    error,
                }),
            }
        }
        Self {
            name: spec.name().clone(),
            revision,
            info,
            tools,
            skipped,
            ready,
        }
    }

    /// The server's name, as the host configured it.
    #[must_use]
    pub fn name(&self) -> &ServerName {
        &self.name
    }

    /// The MCP revision both sides speak, as the server answered it.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// What the server said about itself, if it did.
    #[must_use]
    pub fn info(&self) -> Option<&ServerInfo> {
        self.info.as_ref()
    }

    /// The server's tools, in the order it listed them, each named `mcp__<server>__<tool>`. The list is frozen at
    /// connect: a `notifications/tools/list_changed` is counted ([`McpStats::list_changed`]), never applied, because
    /// the tool list is part of every request's prefix.
    #[must_use]
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.tools.clone()
    }

    /// The tools that were listed and not registered, in the server's order.
    #[must_use]
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// The connection's counters.
    #[must_use]
    pub fn stats(&self) -> McpStats {
        self.ready.stats()
    }

    /// Whether the server still serves; once dead, its tools fail with the reason on every call.
    #[must_use]
    pub fn state(&self) -> ServerState {
        self.ready.state()
    }

    /// The last bytes the server wrote to stderr, as text (bounded; never shown unless the host shows it).
    #[must_use]
    pub fn stderr_tail(&self) -> String {
        self.ready.stderr_tail()
    }

    /// Ends the server as MCP's stdio transport asks: its input closed, then its process group terminated, then
    /// killed, each step after a two-second grace. From the start every call to its tools fails with
    /// [`McpError::Closed`](super::McpError::Closed).
    ///
    /// # Cancel safety
    ///
    /// No token: a shutdown is short and bounded (at most two graces). Dropped part way, the server may still be winding
    /// down, and it is killed when the last of this handle and its tools is dropped.
    pub async fn shutdown(&self) {
        self.ready.shutdown(SHUTDOWN_GRACE).await;
    }
}

/// The spec of `listed` under `server` and the tool's own name, or why it is skipped.
fn tool_spec(
    server: &ServerName,
    listed: &RemoteTool,
    taken: &[ToolName],
) -> Result<(ToolSpec, McpToolName), ToolError> {
    let own = McpToolName::new(server, listed.name.as_str()).map_err(ToolError::Mcp)?;
    let name = name::registered(server, own.as_str());
    let spec = ToolSpec::new(
        &name,
        listed.description.as_deref().unwrap_or_default(),
        listed.input_schema.get(),
    )?;
    if taken.contains(spec.name()) {
        return Err(ToolError::DuplicateTool { name });
    }
    Ok((spec, own))
}
