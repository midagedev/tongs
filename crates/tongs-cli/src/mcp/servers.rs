use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tongs_core::engine::CancellationToken;
use tongs_core::mcp::{
    self, Lingering, McpError, McpServer, PREFIX, ServerName, ServerSpec, ServerState, is_mcp_tool,
};
use tongs_core::tools::{Rules, Sense, ShellEnv, Subject, Tool};
use tongs_tui::{McpCard, McpListing, McpState, SkippedTool};

use super::rows;
use super::together::together;
use crate::config::McpServer as Listed;
use crate::exit::Exit;
use crate::signals::Signals;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Off {
    NoMcp,
    NoTools,
}

impl Off {
    pub(super) const fn flag(self) -> &'static str {
        match self {
            Self::NoMcp => "--no-mcp",
            Self::NoTools => "--no-tools",
        }
    }
}

pub(crate) enum Started {
    Ready(Servers),
    Ended(Exit),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Starting {
    Under,
    Cancelling,
}

enum Outcome {
    Running(McpServer),
    Failed(McpError),
    Cancelled,
}

impl Outcome {
    const fn standing(&self) -> Standing {
        match self {
            Self::Running(_) => Standing::Running,
            Self::Failed(_) => Standing::Failed,
            Self::Cancelled => Standing::Cancelled,
        }
    }

    fn of(result: Result<McpServer, McpError>) -> Self {
        match result {
            Ok(server) => Self::Running(server),
            Err(McpError::StartCancelled { .. }) => Self::Cancelled,
            Err(error) => Self::Failed(error),
        }
    }
}

struct Entry {
    name: ServerName,
    outcome: Outcome,
}

enum Mode {
    Off(Off),
    Listed(Vec<Entry>),
}

struct Offer {
    server: ServerName,
    tool: Arc<dyn Tool>,
}

impl Offer {
    fn name(&self) -> &str {
        self.tool.spec().name().as_str()
    }
}

struct Clash {
    server: ServerName,
    registered: String,
    holder: ServerName,
}

impl Clash {
    fn own_name(&self) -> &str {
        let head = format!("{PREFIX}{}__", self.server);
        self.registered
            .strip_prefix(&head)
            .unwrap_or(&self.registered)
    }
}

pub(crate) struct Servers {
    mode: Mode,
    file: Option<PathBuf>,
    tools: Vec<Offer>,
    clashes: Vec<Clash>,
}

impl fmt::Debug for Servers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match &self.mode {
            Mode::Off(why) => format!("off by {}", why.flag()),
            Mode::Listed(entries) => format!("{} listed", entries.len()),
        };
        f.debug_struct("Servers")
            .field("mode", &mode)
            .field("file", &self.file)
            .field("tools", &self.tools.len())
            .field("clashes", &self.clashes.len())
            .finish_non_exhaustive()
    }
}

impl Servers {
    pub(crate) fn off(why: Off) -> Self {
        Self {
            mode: Mode::Off(why),
            file: None,
            tools: Vec::new(),
            clashes: Vec::new(),
        }
    }

    async fn start(
        listed: &[Listed],
        env: &ShellEnv,
        cwd: &Path,
        file: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Self, McpError> {
        let mut specs = Vec::with_capacity(listed.len());
        for server in listed {
            let name = ServerName::new(&server.name)?;
            specs.push(
                ServerSpec::new(name, &server.command)
                    .with_args(server.args.iter().cloned())
                    .with_env(server.env.iter().cloned().collect())
                    .with_cwd(cwd.to_path_buf()),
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
        Ok(Self {
            file: file.map(Path::to_path_buf),
            ..Self::listed(entries)
        })
    }

    pub(crate) async fn start_until(
        listed: &[Listed],
        env: &ShellEnv,
        cwd: &Path,
        file: Option<&Path>,
        signals: &mut Signals,
    ) -> Result<Started, McpError> {
        let cancel = CancellationToken::new();
        let start = Self::start(listed, env, cwd, file, &cancel);
        tokio::pin!(start);
        let mut phase = Starting::Under;
        loop {
            match signals.or_exit(start.as_mut()).await {
                Ok(servers) => return servers.map(Started::Ready),
                Err(exit) => match (phase, exit) {
                    (Starting::Under, Exit::Interrupted) => {
                        cancel.cancel();
                        phase = Starting::Cancelling;
                    }
                    (Starting::Under | Starting::Cancelling, exit) => {
                        return Ok(Started::Ended(exit));
                    }
                },
            }
        }
    }

    fn listed(entries: Vec<Entry>) -> Self {
        let mut held: BTreeMap<String, ServerName> = BTreeMap::new();
        let mut tools = Vec::new();
        let mut clashes = Vec::new();
        for entry in &entries {
            let Outcome::Running(server) = &entry.outcome else {
                continue;
            };
            for tool in server.tools() {
                let registered = tool.spec().name().as_str().to_owned();
                if let Some(holder) = held.get(&registered) {
                    clashes.push(Clash {
                        server: entry.name.clone(),
                        registered,
                        holder: holder.clone(),
                    });
                } else {
                    held.insert(registered, entry.name.clone());
                    tools.push(Offer {
                        server: entry.name.clone(),
                        tool,
                    });
                }
            }
        }
        Self {
            mode: Mode::Listed(entries),
            file: None,
            tools,
            clashes,
        }
    }

    pub(crate) fn tools(&self) -> impl Iterator<Item = &Arc<dyn Tool>> {
        self.tools.iter().map(|offer| &offer.tool)
    }

    #[must_use]
    pub(crate) fn start_rows(&self) -> Vec<String> {
        let Mode::Listed(entries) = &self.mode else {
            return Vec::new();
        };
        let mut out: Vec<String> = entries
            .iter()
            .filter_map(|entry| match &entry.outcome {
                Outcome::Running(_) => None,
                Outcome::Failed(error) => {
                    Some(rows::start_failed(&entry.name, error, self.file.as_deref()))
                }
                Outcome::Cancelled => Some(rows::start_failed(
                    &entry.name,
                    &McpError::StartCancelled {
                        server: entry.name.clone(),
                    },
                    self.file.as_deref(),
                )),
            })
            .collect();
        for entry in entries {
            let left_out: Vec<&str> = self
                .clashes
                .iter()
                .filter(|clash| clash.server == entry.name)
                .map(|clash| clash.registered.as_str())
                .collect();
            if !left_out.is_empty() {
                out.push(rows::name_clash(&entry.name, &left_out));
            }
        }
        out
    }

    #[must_use]
    pub(crate) fn session_rows(&self, session: &InSession) -> Vec<String> {
        let mut out = rows::unavailable(self, &session.unavailable);
        let Mode::Listed(entries) = &self.mode else {
            return out;
        };
        for entry in entries {
            let absent: Vec<&str> = self
                .offered_by(&entry.name)
                .map(Offer::name)
                .filter(|name| !session.names.contains(*name))
                .collect();
            if !absent.is_empty() {
                out.push(rows::not_in_session(&entry.name, absent.len()));
            }
        }
        for entry in entries {
            let changed: Vec<&str> = self
                .offered_by(&entry.name)
                .map(Offer::name)
                .filter(|name| session.changed.contains(*name))
                .collect();
            if !changed.is_empty() {
                out.push(rows::tool_changed(&entry.name, &changed));
            }
        }
        out
    }

    fn offered_by<'a>(&'a self, server: &'a ServerName) -> impl Iterator<Item = &'a Offer> {
        self.tools
            .iter()
            .filter(move |offer| offer.server == *server)
    }

    pub(super) fn owner_of(&self, tool: &str) -> Owner<'_> {
        match &self.mode {
            Mode::Off(why) => Owner::Off(*why),
            Mode::Listed(entries) => {
                let mut heads: Vec<(&ServerName, Standing)> = entries
                    .iter()
                    .filter(|entry| tool.starts_with(&format!("{PREFIX}{}__", entry.name)))
                    .map(|entry| (&entry.name, entry.outcome.standing()))
                    .collect();
                match heads.len() {
                    0 => Owner::NotListed,
                    1 => heads
                        .pop()
                        .map_or(Owner::NotListed, |(name, how)| Owner::Listed { name, how }),
                    _ => Owner::Several(heads),
                }
            }
        }
    }

    fn lists(&self, server: &ServerName) -> bool {
        matches!(&self.mode, Mode::Listed(entries) if entries.iter().any(|entry| &entry.name == server))
    }

    fn start_row_explains(&self, tool: &str) -> bool {
        match self.owner_of(tool) {
            Owner::Listed { how, .. } => how != Standing::Running,
            Owner::Several(heads) => heads.iter().all(|(_, how)| *how != Standing::Running),
            Owner::Off(_) | Owner::NotListed => false,
        }
    }

    #[must_use]
    pub(crate) fn rule_rows(&self, rules: &Rules, names: &[String]) -> Vec<String> {
        let mut rows = Vec::new();
        let mut more = 0usize;
        for sense in [Sense::Deny, Sense::Allow] {
            for rule in rules.of(sense) {
                let matches_nothing = match rule.subject() {
                    Subject::Tool(name) => {
                        is_mcp_tool(name.as_str())
                            && !names.iter().any(|held| held == name.as_str())
                            && !self.start_row_explains(name.as_str())
                    }
                    Subject::Server(server) => !self.lists(server),
                    Subject::Command => false,
                };
                if !matches_nothing {
                    continue;
                }
                if rows.len() < rows::RULE_ROWS {
                    rows.push(rows::rule_matches_no_tool(sense, rule));
                } else {
                    more += 1;
                }
            }
        }
        if more > 0 {
            rows.push(rows::more_rules(more));
        }
        rows
    }

    #[must_use]
    pub(crate) fn listing(&self, session: &SessionTools) -> McpListing {
        match &self.mode {
            Mode::Off(why) => McpListing::Off {
                flag: why.flag().to_owned(),
            },
            Mode::Listed(entries) => McpListing::Servers(
                entries
                    .iter()
                    .map(|entry| self.card(entry, session))
                    .collect(),
            ),
        }
    }

    fn card(&self, entry: &Entry, session: &SessionTools) -> McpCard {
        let name = entry.name.to_string();
        match &entry.outcome {
            Outcome::Failed(error) => McpCard {
                name,
                state: McpState::Failed {
                    why: error.to_string(),
                },
                tools: 0,
                in_session: 0,
                skipped: Vec::new(),
                list_changed: 0,
            },
            Outcome::Cancelled => McpCard {
                name,
                state: McpState::Cancelled,
                tools: 0,
                in_session: 0,
                skipped: Vec::new(),
                list_changed: 0,
            },
            Outcome::Running(server) => {
                let offered = self.offered_by(&entry.name).count();
                let in_session = match session {
                    SessionTools::Made => offered,
                    SessionTools::Saved(header) => self
                        .offered_by(&entry.name)
                        .filter(|offer| header.names.contains(offer.name()))
                        .count(),
                };
                let mut skipped: Vec<SkippedTool> = server
                    .skipped()
                    .iter()
                    .map(|skipped| SkippedTool {
                        name: skipped.tool().to_owned(),
                        why: skipped.to_string(),
                    })
                    .collect();
                skipped.extend(
                    self.clashes
                        .iter()
                        .filter(|clash| clash.server == entry.name)
                        .map(|clash| SkippedTool {
                            name: clash.own_name().to_owned(),
                            why: rows::clash_reason(&clash.registered, &clash.holder),
                        }),
                );
                McpCard {
                    name,
                    state: match server.state() {
                        ServerState::Live => McpState::Running,
                        ServerState::Dead(reason) => McpState::Exited {
                            why: reason.to_string(),
                        },
                    },
                    tools: offered,
                    in_session,
                    skipped,
                    list_changed: server.stats().list_changed,
                }
            }
        }
    }

    pub(crate) async fn shutdown_until(
        &self,
        signals: &mut Signals,
        waiting: impl FnOnce(&[&ServerName]),
    ) -> Shutdown {
        let Mode::Listed(entries) = &self.mode else {
            return Shutdown::Finished;
        };
        let closings = entries
            .iter()
            .filter_map(|entry| match &entry.outcome {
                Outcome::Running(server) => Some(server.close_input()),
                Outcome::Failed(_) | Outcome::Cancelled => None,
            })
            .collect();
        let lingering: Vec<Lingering<'_>> = match signals.or_exit(together(closings)).await {
            Ok(first) => first.into_iter().flatten().collect(),
            Err(exit) => return Shutdown::Cut(exit),
        };
        if lingering.is_empty() {
            return Shutdown::Finished;
        }
        let names: Vec<&ServerName> = lingering.iter().map(Lingering::name).collect();
        waiting(&names);
        let ends = lingering.into_iter().map(Lingering::end).collect();
        match signals.or_exit(together::<(), _>(ends)).await {
            Ok(_) => Shutdown::Finished,
            Err(exit) => Shutdown::Cut(exit),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shutdown {
    Finished,
    Cut(Exit),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InSession {
    names: BTreeSet<String>,
    changed: BTreeSet<String>,
    unavailable: Vec<String>,
}

impl InSession {
    pub(crate) fn offers(&self, name: &str) -> bool {
        self.names.contains(name) && !self.unavailable.iter().any(|missing| missing == name)
    }

    pub(crate) fn new(names: Vec<String>, changed: Vec<String>, unavailable: Vec<String>) -> Self {
        Self {
            names: names.into_iter().collect(),
            changed: changed.into_iter().collect(),
            unavailable,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) enum SessionTools {
    #[default]
    Made,
    Saved(Box<InSession>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Owner<'a> {
    Off(Off),
    Listed { name: &'a ServerName, how: Standing },
    Several(Vec<(&'a ServerName, Standing)>),
    NotListed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    Running,
    Failed,
    Cancelled,
}

#[cfg(test)]
mod tests;
