//! `McpServer`: the host's handle on one connected server: its tools, what was skipped and why, its counters, and its
//! shutdown.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use super::listing::{Fitting, Offered, Skipped};
use super::name::{self, McpToolName, ServerName};
use super::protocol::{AfterClose, Listed, McpStats, Ready, Revision, ServerInfo, ServerState};
use super::spec::ServerSpec;
use super::tool::McpTool;
use crate::tools::{Tool, ToolError, ToolName, ToolSpec};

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
    /// How long it has to exit at each step of a shutdown: the spec's.
    grace: Duration,
}

impl McpServer {
    /// The handle over a listed server: each listed tool becomes a [`Tool`] or a [`Skipped`], in the server's
    /// order. The work is bounded: the list has at most `MAX_TOOLS` tools, each within its size limits, and the
    /// duplicate check is a set.
    pub(super) fn new(spec: &ServerSpec, listed: Listed) -> Self {
        let Listed {
            ready,
            revision,
            info,
            tools: remote,
        } = listed;
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let mut skipped = Vec::new();
        let mut taken: BTreeSet<ToolName> = BTreeSet::new();
        for offered in remote {
            let fitting = match offered {
                Offered::Fits(fitting) => fitting,
                Offered::Skip(skip) => {
                    skipped.push(skip);
                    continue;
                }
            };
            match tool_spec(spec.name(), fitting, &mut taken) {
                Ok((tool_spec, own)) => tools.push(Arc::new(McpTool::new(
                    tool_spec,
                    own,
                    ready.clone(),
                    spec.call_timeout(),
                    spec.output_cap(),
                ))),
                Err(skip) => skipped.push(skip),
            }
        }
        Self {
            name: spec.name().clone(),
            revision,
            info,
            tools,
            skipped,
            ready,
            grace: Duration::from_millis(spec.shutdown_grace().get()),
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
    /// killed, each step after the spec's grace (two seconds unless the spec says otherwise). From the start every call
    /// to its tools fails with [`McpError::Closed`](super::McpError::Closed).
    ///
    /// # What is over when it returns
    ///
    /// A server that ended at the input's close or at the SIGTERM was waited for: it is gone, not a zombie. One that had to
    /// be killed was sent SIGKILL, which is not waited for. A process of the group that kept the server's output open is
    /// waited for as the end of that output, which closes as the process exits. None of the server's descendants is this
    /// host's child, so none is reaped here: init reaps them, and for a moment after this returns one may be finishing its
    /// exit or waiting for init. A caller that looks for one waits for it to be gone, bounded, and does not look once.
    ///
    /// # Cancel safety
    ///
    /// No token: a shutdown is short and bounded, by at most three graces: the close notice's room in the writer's queue
    /// (a wait only when the server has stopped reading with the queue full, else it is none), the server's exit after
    /// its input is closed, and its exit after its group is terminated. Dropped part way, the server may still be
    /// winding down, and it is killed when the last of this handle and its tools is dropped.
    pub async fn shutdown(&self) {
        if let Some(lingering) = self.close_input().await {
            lingering.end().await;
        }
    }

    /// The first step of [`shutdown`](Self::shutdown): the server's input is closed and it has one grace to exit. `None`
    /// when it has; else the server that is still here, which [`Lingering::end`] ends. A host that wants to say that a
    /// shutdown is waiting calls the two steps itself, and the second only for a server the first left.
    ///
    /// # Cancel safety
    ///
    /// As [`shutdown`](Self::shutdown).
    pub async fn close_input(&self) -> Option<Lingering<'_>> {
        match self.ready.close_input(self.grace).await {
            AfterClose::Gone => None,
            AfterClose::Running => Some(Lingering { server: self }),
        }
    }
}

/// A server whose input was closed and that has not exited: the way to the shutdown's second step, which only a server
/// that is still here can be given.
pub struct Lingering<'a> {
    server: &'a McpServer,
}

impl Lingering<'_> {
    /// The server's name.
    #[must_use]
    pub fn name(&self) -> &ServerName {
        &self.server.name
    }

    /// The rest of the shutdown: the server's process group is terminated, then, after the grace, killed.
    ///
    /// # Cancel safety
    ///
    /// As [`McpServer::shutdown`].
    pub async fn end(self) {
        self.server.ready.end_group(self.server.grace).await;
    }
}

/// The spec of `fitting` under `server` and the tool's own name, with the registered name added to `taken`; or why it
/// is skipped. A name already in `taken` is a second tool of one name.
fn tool_spec(
    server: &ServerName,
    fitting: Fitting,
    taken: &mut BTreeSet<ToolName>,
) -> Result<(ToolSpec, McpToolName), Skipped> {
    let Fitting {
        name: own,
        description,
        schema,
    } = fitting;
    let name = name::registered(server, own.as_str());
    let unusable = |tool: &McpToolName, error: ToolError| Skipped::Unusable {
        tool: tool.clone(),
        error,
    };
    let spec = ToolSpec::new(
        &name,
        description.as_deref().unwrap_or_default(),
        schema.get(),
    )
    .map_err(|error| unusable(&own, error))?;
    if !taken.insert(spec.name().clone()) {
        return Err(unusable(&own, ToolError::DuplicateTool { name }));
    }
    Ok((spec, own))
}
