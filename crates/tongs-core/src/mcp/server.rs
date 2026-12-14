use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use super::listing::{Fitting, Offered, Skipped};
use super::name::{self, McpToolName, ServerName};
use super::protocol::{AfterClose, Listed, McpStats, Ready, Revision, ServerInfo, ServerState};
use super::spec::ServerSpec;
use super::tool::McpTool;
use crate::tools::{Tool, ToolError, ToolName, ToolSpec};

pub struct McpServer {
    name: ServerName,
    revision: Revision,
    info: Option<ServerInfo>,
    tools: Vec<Arc<dyn Tool>>,
    skipped: Vec<Skipped>,
    ready: Ready,
    grace: Duration,
}

impl McpServer {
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

    #[must_use]
    pub fn name(&self) -> &ServerName {
        &self.name
    }

    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    #[must_use]
    pub fn info(&self) -> Option<&ServerInfo> {
        self.info.as_ref()
    }

    #[must_use]
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.tools.clone()
    }

    #[must_use]
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    #[must_use]
    pub fn stats(&self) -> McpStats {
        self.ready.stats()
    }

    #[must_use]
    pub fn state(&self) -> ServerState {
        self.ready.state()
    }

    #[must_use]
    pub fn stderr_tail(&self) -> String {
        self.ready.stderr_tail()
    }

    pub async fn shutdown(&self) {
        if let Some(lingering) = self.close_input().await {
            lingering.end().await;
        }
    }

    pub async fn close_input(&self) -> Option<Lingering<'_>> {
        match self.ready.close_input(self.grace).await {
            AfterClose::Gone => None,
            AfterClose::Exited | AfterClose::Running => Some(Lingering { server: self }),
        }
    }
}

pub struct Lingering<'a> {
    server: &'a McpServer,
}

impl Lingering<'_> {
    #[must_use]
    pub fn name(&self) -> &ServerName {
        &self.server.name
    }

    pub async fn end(self) {
        self.server.ready.end_group(self.server.grace).await;
    }
}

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

    const FAKE: &str = include_str!("../../../../tests/mcp/fake-server.sh");

    // PIN(2026-12-12): before the reader waited for the process, the first step waited out the whole grace of 2 s:
    // measured 2.00 s here, 2.05 s for one `tongs run` with the fake and 4.12 s for that run's test. The process's exit
    // ends it now, and the SIGTERM ends the helper: [m: 2026-12-12, a 20-core aarch64 Linux host, 60 calls each of
    // `close_input` and `shutdown` beside a load average of 5, medians 0.22-0.26 ms and 0.31-0.45 ms; 160 more of each
    // under 40 busy processes, medians 0.13-0.32 ms and 0.29-0.88 ms, at most 3.8 ms and 7.9 ms]. The bound is 1 s: more
    // than a hundred times the most measured under that load, and half of the grace, so a return to the old wait shows.
    const WITHIN: Duration = Duration::from_secs(1);

    // PIN(2026-12-12): the five seconds `gone` in `tests/mcp.rs` gives a process to be reaped.
    const REAPED_WITHIN: Duration = Duration::from_secs(5);

    struct Held {
        server: McpServer,
        dir: PathBuf,
        process: Pid,
        helper: Pid,
    }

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
