//! [`Servers`]: the owner of the MCP servers of one process, and the two states a start can leave it in.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tongs_core::engine::CancellationToken;
use tongs_core::mcp::{
    self, GroupHandle, Lingering, McpError, McpServer, ServerName, ServerSpec, ServerState,
};
use tongs_core::mcp::{PREFIX, is_mcp_tool};
use tongs_core::tools::{Rules, Sense, ShellEnv, Subject, Tool};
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

/// One MCP tool this process offers, and the server it is of: the server travels with the tool, so no row has to read it
/// back out of the joined name `mcp__SERVER__tool`, which two servers' names can both make.
struct Offer {
    server: ServerName,
    tool: Arc<dyn Tool>,
}

impl Offer {
    /// The name the tool is registered under.
    fn name(&self) -> &str {
        self.tool.spec().name().as_str()
    }
}

/// A tool a running server listed that this process does not offer, because the name it registers under is already one of
/// a tool of a server that comes before it in the config file.
struct Clash {
    /// The server whose tool is left out.
    server: ServerName,
    /// The name both register under, `mcp__SERVER__tool`.
    registered: String,
    /// The server that has the name.
    holder: ServerName,
}

impl Clash {
    /// The tool's own name on its server: the registered name without its `mcp__SERVER__` head.
    fn own_name(&self) -> &str {
        let head = format!("{PREFIX}{}__", self.server);
        self.registered
            .strip_prefix(&head)
            .unwrap_or(&self.registered)
    }
}

/// The panic hook that was in place before [`Servers`] installed its process-group cleanup hook.
type PanicHook = dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static;

/// Keeps a panic hook installed that kills every running MCP server's process group before aborting, and restores the
/// previous hook when dropped outside a panic.
struct PanicGuard(Arc<PanicHook>);

impl PanicGuard {
    fn install(handles: Vec<GroupHandle>) -> Self {
        let previous: Arc<PanicHook> = Arc::from(panic::take_hook());
        let guard = Self(Arc::clone(&previous));
        panic::set_hook(Box::new(move |info| {
            for handle in &handles {
                handle.kill();
            }
            previous(info);
        }));
        guard
    }
}

impl Drop for PanicGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        drop(panic::take_hook());
        let previous = Arc::clone(&self.0);
        panic::set_hook(Box::new(move |info| previous(info)));
    }
}

/// The servers of this process.
pub(crate) struct Servers {
    mode: Mode,
    /// The config file the servers were listed in, which a row about a server that did not start names; none when no file
    /// was in force or the servers were not started from one.
    file: Option<PathBuf>,
    /// The tools of the running servers that are offered, in the order of the servers' names and each one's own order,
    /// built once when the servers were started and never again: the list a session's header freezes is this one for
    /// every session of the process (`/new`, a session chosen in the list), whatever a server does afterwards.
    tools: Vec<Offer>,
    /// The tools of running servers left out because their registered name was taken, in the order they were met.
    clashes: Vec<Clash>,
    /// Panic-hook cleanup for running server process groups so `panic = "abort"` still ends MCP children.
    panic_guard: Option<PanicGuard>,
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
            .field("file", &self.file)
            .field("tools", &self.tools.len())
            .field("clashes", &self.clashes.len())
            .finish_non_exhaustive()
    }
}

impl Servers {
    /// A process that starts no server because `why` says so.
    pub(crate) fn off(why: Off) -> Self {
        Self {
            mode: Mode::Off(why),
            file: None,
            tools: Vec::new(),
            clashes: Vec::new(),
            panic_guard: None,
        }
    }

    /// Starts every server of `listed` at the same time, each with its own start timeout, and keeps how each ended.
    /// `env` is the allow-list the `shell` tool gets; a server's own `env` is set over it. Each starts in `cwd`, the
    /// folder the chat works in, so an argument that names `.` means that folder and not the one tongs was started in.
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

    /// [`start`](Self::start) with the signals listened for: the first SIGINT cancels the starts under way (they are
    /// reported as cancelled, by name) and the command goes on without them; a second signal, or a first that is not
    /// SIGINT, ends the command with that signal's exit. When the start and a signal are both ready the signal wins
    /// ([`Signals::or_exit`]): the answer is named by rule, not by scheduling.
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
                Ok(servers) => {
                    return servers.map(|mut ready| {
                        ready.install_panic_cleanup();
                        Started::Ready(ready)
                    });
                }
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

    /// The servers `entries` with their tools gathered once. Two servers can register one name (`a` with a tool `b__c` and
    /// `a__b` with a tool `c` both make `mcp__a__b__c`): the tool of the server that comes first in `entries` (the config
    /// file's order, which is the order of the names) is offered, and the other is left out and named, so one server's tool
    /// names never stop the chat.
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
            panic_guard: None,
        }
    }

    /// Installs a panic hook that kills every running server's process group before the process aborts.
    fn install_panic_cleanup(&mut self) {
        let Mode::Listed(entries) = &self.mode else {
            return;
        };
        let handles: Vec<GroupHandle> = entries
            .iter()
            .filter_map(|entry| match &entry.outcome {
                Outcome::Running(server) => Some(server.group_handle()),
                Outcome::Failed(_) | Outcome::Cancelled => None,
            })
            .collect();
        if !handles.is_empty() {
            self.panic_guard = Some(PanicGuard::install(handles));
        }
    }

    /// The tools of the running servers that are offered: the list every session of this process is made with. Built once
    /// at the start.
    pub(crate) fn tools(&self) -> impl Iterator<Item = &Arc<dyn Tool>> {
        self.tools.iter().map(|offer| &offer.tool)
    }

    /// The rows the chat shows before its first prompt: one for each server that did not start (a failure by its error, a
    /// cancel by name), then one for each server whose tools were left out because their names were taken. Nothing for a
    /// server that is running with every tool offered, and nothing at all for a process that started none.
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

    /// The rows that say how the MCP tools of a reopened session stand against the tools this process offers: first the
    /// ones its header lists that are not here now, each row naming the server they were of and why it is not here (it
    /// failed to start, was cancelled, was left out by a flag, is not in the config file, or no longer lists the tool); then,
    /// for each server, the tools it offers that the session was not made with (`mcp_tools_not_in_session`: the header is
    /// the session's list, never made again, so the model is never offered them); then the tools whose description or schema
    /// is not the header's (`mcp_tool_changed`). A name that is not an MCP tool's gets no row: the core answers a call to it
    /// `unknown_tool` as before.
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

    /// The tools of `server` that are offered, in their order.
    fn offered_by<'a>(&'a self, server: &'a ServerName) -> impl Iterator<Item = &'a Offer> {
        self.tools
            .iter()
            .filter(move |offer| offer.server == *server)
    }

    /// Whose a tool that is not here is, for [`rows::unavailable`]. The header holds only the joined name
    /// `mcp__<server>__<tool>`, which two listed servers can both make (`a` with a tool `b__c`, `a__b` with a tool `c`), so
    /// the server is named only when one listed name is a head of it; with more than one the row names each of them and how
    /// it stands, and never picks one.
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

    /// Whether the config file lists a server of this name, started or not.
    fn lists(&self, server: &ServerName) -> bool {
        matches!(&self.mode, Mode::Listed(entries) if entries.iter().any(|entry| &entry.name == server))
    }

    /// Whether the start row of a server that did not run says why `tool` is not here: the one server of the file whose
    /// name heads it failed or was cancelled, or every server whose name heads it did. A running server that does not list
    /// the tool is no such reason, and neither is a name no server of the file heads.
    fn start_row_explains(&self, tool: &str) -> bool {
        match self.owner_of(tool) {
            Owner::Listed { how, .. } => how != Standing::Running,
            Owner::Several(heads) => heads.iter().all(|(_, how)| *how != Standing::Running),
            Owner::Off(_) | Owner::NotListed => false,
        }
    }

    /// The rows about the `rules` that match no tool this chat has: a rule that names an MCP tool that is not in `names`
    /// (the tools every session of the chat is made with), or every tool of a server the config file does not list.
    /// Deny rules come first: one protects nothing. A rule for a built-in tool or a shell command is not judged here (a
    /// command is whatever the model writes), and a rule for a tool, or every tool, of a server the file lists that
    /// failed to start or was cancelled gets no row of its own: that server's start row ([`Servers::start_rows`]) says
    /// why the tool is not here, once. At most [`rows::RULE_ROWS`] rows, then one that counts the rest.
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

    /// What `/mcp` lists now: the state is read at the call, so a server that has exited since it started says so. For a
    /// session saved before, each card says how many of its tools that session has; a session made now has every tool of
    /// this process and the cards say nothing of it.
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

    /// One server as `/mcp` lists it, its state read now.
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

    /// Ends every running server as MCP's stdio transport asks, all at the same time: the input of each is closed and it
    /// has a grace to exit; the ones still here are then named through `waiting` (once, before the wait), and sent SIGTERM,
    /// then SIGKILL, each after a grace. A server that failed or was cancelled has nothing left to end. Which servers
    /// `waiting` names is decided by whether the first step left them alive, which it does when the grace of that step ran
    /// out on them: a server that exits at the input's close is never named, one that takes the whole grace is.
    ///
    /// `waiting` has no result: what it writes is a courtesy, and a failure of it must never stop the second step, which
    /// is what ends a server that ignores its input. The caller keeps what it needs of that failure.
    ///
    /// A signal that arrives while the shutdown waits ends the wait at once ([`Signals::or_exit`]): [`Shutdown::Cut`] with
    /// its exit. The servers still here are then ended by their drop, which kills their process groups, when the caller
    /// lets go of this owner and every tool of it.
    ///
    /// # Cancel safety
    ///
    /// Dropped part way, the servers still winding down are killed when this owner and every tool of it are dropped.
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

/// How ending the servers went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shutdown {
    /// Every server was ended, or there was none to end.
    Finished,
    /// A signal came while it waited: the wait stopped there, and this is the signal's exit.
    Cut(Exit),
}

/// What a session's header says of its tools, read when the session was opened: which names it lists, which of those this
/// process has no tool for, and which have a description or schema other than the header's.
#[derive(Clone, Debug, Default)]
pub(crate) struct InSession {
    /// Every name the header lists.
    names: BTreeSet<String>,
    /// The names the header lists whose bytes there are not the tool's now.
    changed: BTreeSet<String>,
    /// The names the header lists that this process has no tool for, in the header's order.
    unavailable: Vec<String>,
}

impl InSession {
    /// Whether the session lists `name` and this process has a tool for it.
    pub(crate) fn offers(&self, name: &str) -> bool {
        self.names.contains(name) && !self.unavailable.iter().any(|missing| missing == name)
    }

    /// A session's tools as the core reports them: [`Session::tool_names`](tongs_core::run::Session::tool_names),
    /// [`Session::changed_tools`](tongs_core::run::Session::changed_tools) and
    /// [`Session::unavailable_tools`](tongs_core::run::Session::unavailable_tools).
    pub(crate) fn new(names: Vec<String>, changed: Vec<String>, unavailable: Vec<String>) -> Self {
        Self {
            names: names.into_iter().collect(),
            changed: changed.into_iter().collect(),
            unavailable,
        }
    }
}

/// The MCP tools of the session on screen: all of this process's when it was made now, or what a saved session's header
/// lists. One fact, so no `None` has to mean "made now" beside a header that may or may not be there.
#[derive(Clone, Debug, Default)]
pub(crate) enum SessionTools {
    /// The session was made just now: its header lists every tool this process offers.
    #[default]
    Made,
    /// The session was saved before: its header lists what [`InSession`] holds, which is not made again.
    Saved(Box<InSession>),
}

/// Which server a tool belongs to, and how that server stands, for a row about a tool that is not here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Owner<'a> {
    /// A flag left every server out.
    Off(Off),
    /// The one server of the file whose name heads the tool's.
    Listed {
        /// Its name.
        name: &'a ServerName,
        /// How its start ended.
        how: Standing,
    },
    /// More than one server of the file has a name that heads the tool's: it may be any of theirs, each with how its start
    /// ended, in the order of the names.
    Several(Vec<(&'a ServerName, Standing)>),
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

#[cfg(test)]
mod tests;
