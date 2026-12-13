//! An MCP client over stdio: a server the host configures becomes a set of [`Tool`](crate::tools::Tool)s.
//!
//! [`connect`] starts the server's command in its own process group, runs MCP's `initialize` handshake and reads its
//! tool list; [`McpServer::tools`] hands the host one tool per listed tool, named `mcp__<server>__<tool>`, with the
//! server's description and `inputSchema` as the bytes it sent. The host registers them like any other tool.
//!
//! - **The tool list is frozen at connect.** It is part of every request's prefix, so it never changes inside a
//!   session: `notifications/tools/list_changed` is counted ([`McpStats::list_changed`]) and never applied.
//! - **The list is bounded.** A server that lists more tools than tongs registers fails the start
//!   ([`McpError::TooManyTools`]); a tool whose description or schema is over its limit is skipped by name
//!   ([`Skipped`]). Text a server chose that an error carries is held to the call's output cap ([`Capped`]) or to its
//!   head ([`ListedText`]).
//! - **Every call asks.** A call's plan holds one [`Effect::Mcp`](crate::tools::Effect::Mcp), which the policy asks
//!   about every time; an "always" answer covers that one tool of that one server
//!   ([`KeyPart::Mcp`](crate::tools::KeyPart::Mcp)). The card shows the call's arguments ([`ShownArguments`]).
//! - **Failure is named.** A server that cannot start, breaks the protocol, exits or does not answer fails by name
//!   ([`McpError`]); a dead server makes its own tools fail by name on every later call and takes nothing else down.
//!   A cancelled or timed-out call is cancelled at the server (`notifications/cancelled`).
//! - **The server's stderr never reaches the terminal.** Its last bytes are kept for error messages.
//!
//! - **The start is a type per state.** Spawned, initialized, listed: each step consumes the one before, and a tool
//!   call can only be made on the listed state, so a step out of order does not compile.
//!
//! JSON-RPC is written here over tokio's process pipes and `serde_json`; no MCP SDK is linked. See `docs/mcp.md`.

mod child;
mod error;
mod listing;
mod name;
mod protocol;
mod rpc;
mod server;
mod shown;
mod spec;
mod text;
mod tool;

use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub use error::{McpError, ServerExit, Unspoken};
pub use listing::{Skipped, ToolPart};
pub use name::{McpToolName, PREFIX, ServerName, is_mcp_tool};
pub use protocol::{McpStats, Revision, ServerInfo, ServerState};
pub use rpc::Method;
pub use server::{GroupHandle, Lingering, McpServer};
pub(crate) use shown::hidden;
pub use shown::{ShowingArguments, ShownArguments};
pub use spec::ServerSpec;
pub use text::{Capped, ListedText};

use crate::tools::ShellEnv;

/// Starts `spec`'s server and opens a session with it: spawn, `initialize`, `notifications/initialized`, then every
/// page of `tools/list`, all within the spec's start timeout.
///
/// The child's environment is `inherited` (the host passes the allow-list it gives `shell`) with the spec's own
/// variables set over it; nothing else of the host's environment reaches it. Its stdout carries MCP; its stderr is
/// kept, bounded, for error messages.
///
/// # Errors
///
/// [`McpError::Unsupported`] off Unix; [`McpError::Spawn`] when the command cannot be started;
/// [`McpError::StartTimeout`] when the start takes longer than its limit; [`McpError::StartCancelled`];
/// [`McpError::Exited`] when the server stops while starting; [`McpError::Protocol`] for anything that is not MCP
/// on its stdout; [`McpError::ServerError`] when it refuses `initialize` or `tools/list`;
/// [`McpError::TooManyTools`] when it lists more tools than tongs registers from one server;
/// [`McpError::VersionRefused`] when it answers a revision tongs does not speak; [`McpError::RevisionUnspoken`] when
/// it refuses `initialize` in a way that shows it speaks only revisions tongs does not (2026-07-28 and later).
///
/// # Cancel safety
///
/// When `cancel` fires the start stops and [`McpError::StartCancelled`] is returned; dropped at any await, the same
/// minus the error. Either way the server's whole process group is killed before this returns or drops: nothing of
/// it is left running.
pub async fn connect(
    spec: &ServerSpec,
    inherited: &ShellEnv,
    cancel: &CancellationToken,
) -> Result<McpServer, McpError> {
    let limits = protocol::StartLimits {
        deadline: Instant::now() + Duration::from_millis(spec.start_timeout().get()),
        cancel,
        after: spec.start_timeout(),
        output_cap: spec.output_cap(),
    };
    let started = protocol::Started::new(spec.name().clone(), child::spawn(spec, inherited)?);
    let listed = started.initialize(&limits).await?.list(&limits).await?;
    Ok(McpServer::new(spec, listed))
}
