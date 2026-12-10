//! [`Servers`]: the owner of the MCP servers of one process, and the two states a start can leave it in.

use std::fmt;
use std::sync::Arc;

use tokio::select;
use tongs_core::engine::CancellationToken;
use tongs_core::mcp::{self, McpError, McpServer, ServerName, ServerSpec, ServerState};
use tongs_core::tools::{ShellEnv, Tool};
use tongs_tui::{McpCard, McpListing, McpState, SkippedTool};

use super::rows;
use super::together::together;
use crate::config::McpServer as Listed;
use crate::exit::Exit;
use crate::signals::Signals;

/// Why a process started no server although the person may have listed some: a flag said so, and nothing is said of the
/// servers beyond that (`/mcp` names the flag).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Off {
    /// `--no-mcp`.
    NoMcp,
    /// `--no-tools`: a chat that lists no tools lists no server's either.
    NoTools,
}

impl Off {
    /// The flag, as typed.
    pub(super) const fn flag(self) -> &'static str {
        match self {
            Self::NoMcp => "--no-mcp",
            Self::NoTools => "--no-tools",
        }
    }
}

/// How a start that listens for signals ended.
pub(crate) enum Started {
    /// The servers, each with how its start ended.
    Ready(Servers),
    /// A signal ended the command before the start did: the servers still starting were dropped, and the core ends the
    /// process group of a start that is dropped.
    Ended(Exit),
}

/// Where a start is: under way, or being cancelled by the first SIGINT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Starting {
    /// Nothing asked it to stop.
    Under,
    /// SIGINT fired the starts' token: they end as cancelled, and a second signal of any kind ends the command.
    Cancelling,
}

/// How one listed server's start ended: each variant owns what exists in that state.
enum Outcome {
    /// It answered `initialize` and listed its tools; the handle is the connection.
    Running(McpServer),
    /// It could not start, by this error. The server is ended.
    Failed(McpError),
    /// The person cancelled the start before it finished. The server is ended.
    Cancelled,
}

impl Outcome {
    /// How the server stands, as a row about one of its missing tools words it.
    const fn standing(&self) -> Standing {
        match self {
            Self::Running(_) => Standing::Running,
            Self::Failed(_) => Standing::Failed,
            Self::Cancelled => Standing::Cancelled,
        }
    }

    /// The outcome of a start that ended with `result`: a cancel is its own state, every other error is a failure.
    fn of(result: Result<McpServer, McpError>) -> Self {
        match result {
            Ok(server) => Self::Running(server),
            Err(McpError::StartCancelled { .. }) => Self::Cancelled,
            Err(error) => Self::Failed(error),
        }
    }
}

/// One listed server and how its start ended.
struct Entry {
    name: ServerName,
    outcome: Outcome,
}

/// What a process holds of MCP: nothing was asked for, or the config file's servers each with its outcome.
enum Mode {
    /// A flag turned MCP off: no server was read or started.
    Off(Off),
    /// The servers the file lists, in the order of their names (the file's own order is not meaningful), each with how its
    /// start ended. Empty when the file lists none.
    Listed(Vec<Entry>),
}

/// The servers of this process.
pub(crate) struct Servers {
    mode: Mode,
    /// The tools of the running servers, in the order of the servers' names and each one's own order, built once when the
    /// servers were started and never again: the list a session's header freezes is this one for every session of the
    /// process (`/new`, a session chosen in the list), whatever a server does afterwards.
    tools: Vec<Arc<dyn Tool>>,
}

impl fmt::Debug for Servers {
    /// What the owner holds, by count: a running server is a connection with no text of its own to show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match &self.mode {
            Mode::Off(why) => format!("off by {}", why.flag()),
            Mode::Listed(entries) => format!("{} listed", entries.len()),
        };
        f.debug_struct("Servers")
            .field("mode", &mode)
            .field("tools", &self.tools.len())
            .finish()
    }
}

impl Servers {
    /// A process that starts no server because `why` says so.
    pub(crate) fn off(why: Off) -> Self {
        Self {
            mode: Mode::Off(why),
            tools: Vec::new(),
        }
    }

    /// Starts every server of `listed` at the same time, each with its own start timeout, and keeps how each ended.
    /// `env` is the allow-list the `shell` tool gets; a server's own `env` is set over it.
    ///
    /// When `cancel` fires the starts still under way end as cancelled, and the ones that had finished keep their
    /// outcome.
    ///
    /// # Errors
    ///
    /// [`McpError::BadServerName`] when a listed name is not a server name: the config file's rule and the core's are
    /// the same, so this is a disagreement between them, said by name and never an unwrap.
    ///
    /// # Cancel safety
    ///
    /// Dropped at any await, every start under way is dropped with it, and each ends its server's process group.
    async fn start(
        listed: &[Listed],
        env: &ShellEnv,
        cancel: &CancellationToken,
    ) -> Result<Self, McpError> {
        let mut specs = Vec::with_capacity(listed.len());
        for server in listed {
            let name = ServerName::new(&server.name)?;
            specs.push(
                ServerSpec::new(name, &server.command)
                    .with_args(server.args.iter().cloned())
                    .with_env(server.env.iter().cloned().collect()),
            );
        }
        let starts = specs
            .iter()
            .map(|spec| mcp::connect(spec, env, cancel))
            .collect();
        let results = together(starts).await;
        let entries: Vec<Entry> = specs
            .iter()
            .zip(results)
            .map(|(spec, result)| Entry {
                name: spec.name().clone(),
                outcome: Outcome::of(result),
            })
            .collect();
        Ok(Self::listed(entries))
    }

    /// [`start`](Self::start) with the signals listened for: the first SIGINT cancels the starts under way (they are
    /// reported as cancelled, by name) and the command goes on without them; a second signal, or a first that is not
    /// SIGINT, ends the command with that signal's exit. When the start and a signal are both ready the start wins: the
    /// answer is named by rule (a biased select), not by scheduling.
    ///
    /// # Errors
    ///
    /// As [`start`](Self::start).
    ///
    /// # Cancel safety
    ///
    /// As [`start`](Self::start); a signal that is not read is kept for the next call of [`Signals::next`].
    pub(crate) async fn start_until(
        listed: &[Listed],
        env: &ShellEnv,
        signals: &mut Signals,
    ) -> Result<Started, McpError> {
        let cancel = CancellationToken::new();
        let start = Self::start(listed, env, &cancel);
        tokio::pin!(start);
        let mut phase = Starting::Under;
        loop {
            select! {
                biased;
                servers = &mut start => return servers.map(Started::Ready),
                exit = signals.next() => match (phase, exit) {
                    (Starting::Under, Exit::Interrupted) => {
                        cancel.cancel();
                        phase = Starting::Cancelling;
                    }
                    (Starting::Under | Starting::Cancelling, exit) => return Ok(Started::Ended(exit)),
                },
            }
        }
    }

    /// The servers `entries` with their tools gathered once.
    fn listed(entries: Vec<Entry>) -> Self {
        let tools = entries
            .iter()
            .flat_map(|entry| match &entry.outcome {
                Outcome::Running(server) => server.tools(),
                Outcome::Failed(_) | Outcome::Cancelled => Vec::new(),
            })
            .collect();
        Self {
            mode: Mode::Listed(entries),
            tools,
        }
    }

    /// The tools of the running servers: the list every session of this process is made with. Built once at the start.
    #[must_use]
    pub(crate) fn tools(&self) -> &[Arc<dyn Tool>] {
        &self.tools
    }

    /// The rows the chat shows before its first prompt: one for each server that did not start (a failure by its error, a
    /// cancel by name). Nothing for a server that is running, and nothing at all for a process that started none.
    #[must_use]
    pub(crate) fn start_rows(&self) -> Vec<String> {
        let Mode::Listed(entries) = &self.mode else {
            return Vec::new();
        };
        entries
            .iter()
            .filter_map(|entry| match &entry.outcome {
                Outcome::Running(_) => None,
                Outcome::Failed(error) => Some(rows::start_failed(&entry.name, error)),
                Outcome::Cancelled => Some(rows::start_failed(
                    &entry.name,
                    &McpError::StartCancelled {
                        server: entry.name.clone(),
                    },
                )),
            })
            .collect()
    }

    /// The rows that say which MCP tools of a reopened session are not here now: `names` are the tools its header lists
    /// that this process has no tool for, and each row names the server they were of and why it is not here (it failed to
    /// start, was cancelled, was left out by a flag, is not in the config file, or no longer lists the tool). A name that
    /// is not an MCP tool's gets no row: the core answers its call `unknown_tool` as before.
    #[must_use]
    pub(crate) fn unavailable_rows(&self, names: &[String]) -> Vec<String> {
        rows::unavailable(self, names)
    }

    /// How `name`'s server stands here, for [`rows::unavailable`]: the longest server name of the file that `tool` is
    /// registered under (`mcp__<server>__<tool>`), since a server name may hold `_` and `a` and `a__b` can both be listed.
    pub(super) fn owner_of(&self, tool: &str) -> Owner<'_> {
        match &self.mode {
            Mode::Off(why) => Owner::Off(*why),
            Mode::Listed(entries) => entries
                .iter()
                .filter(|entry| tool.starts_with(&format!("mcp__{}__", entry.name)))
                .max_by_key(|entry| entry.name.as_str().len())
                .map_or(Owner::NotListed, |entry| Owner::Listed {
                    name: &entry.name,
                    how: entry.outcome.standing(),
                }),
        }
    }

    /// What `/mcp` lists now: the state is read at the call, so a server that has exited since it started says so.
    #[must_use]
    pub(crate) fn listing(&self) -> McpListing {
        match &self.mode {
            Mode::Off(why) => McpListing::Off {
                flag: why.flag().to_owned(),
            },
            Mode::Listed(entries) => McpListing::Servers(entries.iter().map(card).collect()),
        }
    }

    /// Ends every running server as MCP's stdio transport asks, all at the same time: input closed, then SIGTERM, then
    /// SIGKILL, each after a two-second grace. A server that failed or was cancelled has nothing left to end.
    ///
    /// # Cancel safety
    ///
    /// Dropped part way, the servers still winding down are killed when this owner and every tool of it are dropped.
    pub(crate) async fn shutdown(&self) {
        let Mode::Listed(entries) = &self.mode else {
            return;
        };
        let ends = entries
            .iter()
            .filter_map(|entry| match &entry.outcome {
                Outcome::Running(server) => Some(server.shutdown()),
                Outcome::Failed(_) | Outcome::Cancelled => None,
            })
            .collect();
        together::<(), _>(ends).await;
    }
}

/// Which server a tool belongs to, and how that server stands, for a row about a tool that is not here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owner<'a> {
    /// A flag left every server out.
    Off(Off),
    /// A server of the file.
    Listed {
        /// Its name.
        name: &'a ServerName,
        /// How its start ended.
        how: Standing,
    },
    /// No server of that name is in the file.
    NotListed,
}

/// How a listed server's start ended, as a row words it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    /// It runs, and does not list this tool.
    Running,
    /// It failed to start.
    Failed,
    /// Its start was cancelled.
    Cancelled,
}

/// One server as `/mcp` lists it, its state read now.
fn card(entry: &Entry) -> McpCard {
    let name = entry.name.to_string();
    match &entry.outcome {
        Outcome::Failed(error) => McpCard {
            name,
            state: McpState::Failed {
                why: error.to_string(),
            },
            tools: 0,
            skipped: Vec::new(),
            list_changed: 0,
        },
        Outcome::Cancelled => McpCard {
            name,
            state: McpState::Cancelled,
            tools: 0,
            skipped: Vec::new(),
            list_changed: 0,
        },
        Outcome::Running(server) => McpCard {
            name,
            state: match server.state() {
                ServerState::Live => McpState::Running,
                ServerState::Dead(reason) => McpState::Exited {
                    why: reason.to_string(),
                },
            },
            tools: server.tools().len(),
            skipped: server
                .skipped()
                .iter()
                .map(|skipped| SkippedTool {
                    name: skipped.tool().to_owned(),
                    why: skipped.to_string(),
                })
                .collect(),
            list_changed: server.stats().list_changed,
        },
    }
}

#[cfg(test)]
mod tests;
