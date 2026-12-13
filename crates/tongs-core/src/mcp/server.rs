//! `McpServer`: the host's handle on one connected server: its tools, what was skipped and why, its counters, and its
//! shutdown.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use super::listing::{Fitting, Offered, Skipped};
use super::name::{self, McpToolName, ServerName};
use super::protocol::{
    AfterClose, GroupKill, Listed, McpStats, Ready, Revision, ServerInfo, ServerState,
};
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

    /// Ends the server as MCP's stdio transport asks: its input closed and the server waited for, then, unless that
    /// ended it, its process group terminated and killed. Each wait is at most the spec's grace (two seconds unless the
    /// spec says otherwise), and shorter: it is over as soon as the server is gone, or its process has exited and
    /// something it started holds its output open. From the start every call to its tools fails with
    /// [`McpError::Closed`](super::McpError::Closed).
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
    /// when it is gone; else the server that is not, which [`Lingering::end`] ends. The wait is over before the grace
    /// when the server is gone, or its process has exited and something it started holds its output open (the second
    /// step ends what is left of its group); it takes the whole grace when the process is still running. A host that
    /// wants to say that a shutdown is waiting calls the two steps itself, and the second only for a server the first
    /// left.
    ///
    /// # Cancel safety
    ///
    /// As [`shutdown`](Self::shutdown).
    pub async fn close_input(&self) -> Option<Lingering<'_>> {
        match self.ready.close_input(self.grace).await {
            AfterClose::Gone => None,
            AfterClose::Exited | AfterClose::Running => Some(Lingering { server: self }),
        }
    }

    /// A weak handle that kills this server's process group directly, for a host's panic hook when the release profile
    /// uses `panic = "abort"` and drop guards do not run. Does not keep the server connection or tasks alive.
    #[must_use]
    pub fn group_handle(&self) -> GroupHandle {
        GroupHandle(self.ready.group_kill())
    }
}

/// A weak handle that sends `SIGKILL` to one MCP server's process group and marks it released; idempotent after a
/// normal shutdown or drop.
#[derive(Clone)]
pub struct GroupHandle(GroupKill);

impl GroupHandle {
    /// Kills the server's process group immediately if the server is still alive.
    pub fn kill(&self) {
        self.0.kill();
    }
}

/// A server whose shutdown's first step left something to end: its process is still running, or it exited and
/// something it started holds its output open. The way to the second step, which only a server the first step left can
/// be given.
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

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    use tokio::time::sleep;
    use tokio_util::sync::CancellationToken;

    use super::McpServer;
    use crate::mcp::{ServerName, ServerSpec, connect};
    use crate::tools::ShellEnv;
    use crate::units::Millis;

    /// The fake server (`tests/mcp/fake-server.sh`), started as this crate's other tests of the client start it.
    const FAKE: &str = include_str!("../../../../tests/mcp/fake-server.sh");

    /// How long a shutdown's first step may take, from its call to its return, for a server whose process exited at
    /// its input's close while a helper of its group holds its output open (the fake's `grandchild`).
    // PIN(2026-12-12): before the reader waited for the process, the first step waited out the whole grace of 2 s:
    // measured 2.00 s here, 2.05 s for one `tongs run` with the fake and 4.12 s for that run's test. The process's exit
    // ends it now, and the SIGTERM ends the helper: [m: 2026-12-12, a 20-core aarch64 Linux host, 60 calls each of
    // `close_input` and `shutdown` beside a load average of 5, medians 0.22-0.26 ms and 0.31-0.45 ms; 160 more of each
    // under 40 busy processes, medians 0.13-0.32 ms and 0.29-0.88 ms, at most 3.8 ms and 7.9 ms]. The bound is 1 s: more
    // than a hundred times the most measured under that load, and half of the grace, so a return to the old wait shows.
    const WITHIN: Duration = Duration::from_secs(1);

    /// How long a process that was asked to end may take to be gone: a hang's bound, never a speed.
    // PIN(2026-12-12): the five seconds `gone` in `tests/mcp.rs` gives a process to be reaped.
    const REAPED_WITHIN: Duration = Duration::from_secs(5);

    /// A started fake server whose helper holds its output open: the server, its directory, and the pids of its
    /// process and of the helper.
    struct Held {
        server: McpServer,
        dir: PathBuf,
        process: Pid,
        helper: Pid,
    }

    /// Starts the fake with a helper that inherits its output and outlives it (`FAKE_START=grandchild`).
    async fn held(test: &str) -> Held {
        let dir =
            std::env::temp_dir().join(format!("tongs-mcp-held-{test}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("make the test's directory");
        let log = dir.join("transcript");
        let env: BTreeMap<String, String> =
            [("FAKE_START".to_owned(), "grandchild".to_owned())].into();
        let spec = ServerSpec::new(ServerName::new("fake").expect("the name fits"), "/bin/sh")
            .with_args([
                "-c",
                FAKE,
                "fake",
                log.to_str().expect("the directory's name is text"),
            ])
            .with_env(env)
            .with_start_timeout(Millis::new(10_000))
            .with_call_timeout(Millis::new(10_000));
        let server = connect(&spec, &ShellEnv::default(), &CancellationToken::new())
            .await
            .expect("the fake starts");
        // The fake wrote both files before it answered its first line, so each holds its whole number now.
        let pid = |suffix: &str| {
            let written = fs::read_to_string(dir.join(format!("transcript.{suffix}")))
                .expect("the fake wrote its pid");
            Pid::from_raw(written.trim().parse().expect("a whole number"))
        };
        let (process, helper) = (pid("pid"), pid("child"));
        Held {
            server,
            dir,
            process,
            helper,
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.dir).ok();
        }
    }

    /// Whether `pid` is gone, waiting up to [`REAPED_WITHIN`] for it: a process that outlived its parent is reaped by
    /// init, a moment after its output closed.
    async fn gone(pid: Pid) -> bool {
        let until = Instant::now() + REAPED_WITHIN;
        while kill(pid, None).is_ok() {
            if Instant::now() >= until {
                return false;
            }
            sleep(Duration::from_millis(10)).await;
        }
        true
    }

    #[tokio::test]
    async fn a_shutdown_returns_at_once_when_the_server_exited_and_a_helper_holds_its_output() {
        let held = held("shutdown").await;
        let started = Instant::now();
        held.server.shutdown().await;
        let took = started.elapsed();
        assert!(
            kill(held.process, None).is_err(),
            "the run waited for the server's process: it is gone, not a zombie"
        );
        assert!(
            gone(held.helper).await,
            "the group was ended: the helper is gone within the bound"
        );
        assert!(
            took < WITHIN,
            "the process's exit was noticed as it happened, not at the end of the grace: {took:?}"
        );
    }

    #[tokio::test]
    async fn a_server_whose_process_exited_with_its_output_held_is_left_to_the_second_step() {
        let held = held("second-step").await;
        let started = Instant::now();
        let lingering = held
            .server
            .close_input()
            .await
            .expect("something holds the output open: the group is left to be ended");
        let took = started.elapsed();
        assert!(
            kill(held.process, None).is_err(),
            "the first step waited for the server's process before it returned"
        );
        assert!(
            kill(held.helper, None).is_ok(),
            "the first step signals nothing: the helper is still running, left to the second step"
        );
        assert!(
            took < WITHIN,
            "the first step returned at the process's exit, not at the end of the grace: {took:?}"
        );
        lingering.end().await;
        assert!(
            gone(held.helper).await,
            "the second step ended the group: the helper is gone within the bound"
        );
    }
}
