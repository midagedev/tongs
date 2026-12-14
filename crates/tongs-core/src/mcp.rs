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
pub use server::{Lingering, McpServer};
pub(crate) use shown::hidden;
pub use shown::{ShowingArguments, ShownArguments};
pub use spec::ServerSpec;
pub use text::{Capped, ListedText};

use crate::tools::ShellEnv;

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
