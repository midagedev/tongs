//! `tongs chat` (design §11.2, §11.4): a session talked to in this terminal, drawn by `tongs-tui` inline, so the
//! transcript stays in the terminal's scrollback.
//!
//! Everything that can be refused is refused before the terminal is taken, cheapest first: the flags, the config file,
//! the theme, the endpoint, the key, the state directory, the work folder, how the session starts (the project file of
//! a new one, the id of a saved one and whether it belongs to the work folder, the session of this folder `--continue`
//! names), the terminal, then the server and the session.
//! Only then does [`runtime::run`] take the terminal; it gives it back on every way out.
//!
//! - [`map`]: the core's events in the UI's words (pure).
//! - [`listing`]: the saved sessions as the session list's cards (pure).
//! - [`keys`]: who gets a key: the open prompt, then the running turn's cancel, then the composer (pure).
//! - [`controller`]: the chat's state and rules, no I/O.
//! - [`restore`]: a reopened session's transcript, replayed into the UI.
//! - [`resume`]: the line the chat ends with, naming the command that opens its session again.
//! - [`approver`]: the approver that asks the person through the UI.
//! - [`term`]: the terminal's modes, size and input thread.
//! - [`runtime`]: the loop that joins them.

mod approver;
mod change;
mod controller;
mod editor;
mod facts;
mod keys;
mod listing;
mod map;
mod restore;
mod resume;
mod runtime;
mod term;
#[cfg(test)]
mod tests;
mod tree;

use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::task::JoinError;
use tongs_core::engine::openai::OpenAi;
use tongs_core::engine::{Engine, EngineId};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::journal::JournalError;
use tongs_core::run::{Harness, HarnessConfig, Session, SessionError, SessionSpec, Toolset};
use tongs_core::store::{DirStore, Holder};
use tongs_core::tools::{LocalExecutor, SchemaSubset, ShellConfig, ShellEnv, Toolbox};
use tongs_core::workfolder::WorkFolder;
use tongs_tui::{Held, Motion, Notify, Theme};

pub(crate) use keys::KEYS;
pub(crate) use map::under_home;

use self::resume::{Placement, Resume};
use crate::app::current::Current;
use crate::app::project::Project;
use crate::app::{Env, Here, Process, SESSIONS, engine_config};
use crate::args::{ChatArgs, McpUse, Opening, Placing, ProjectFile};
use crate::config::{self, McpServer, Resolved, Setting};
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::mcp::{self, Off, Servers, Shutdown, Started};
use crate::printed::Shell;
use crate::sessions::{self, Admitted};
use crate::signals::Signals;
use crate::state_dir;

/// The variables a `shell` command gets, where set (design §7.5): never the whole environment.
#[cfg(not(windows))]
const SHELL_VARS: [&str; 7] = ["PATH", "HOME", "LANG", "LC_ALL", "TERM", "TMPDIR", "USER"];

/// The variables a `shell` command gets, where set (design §7.5): never the whole environment.
#[cfg(windows)]
const SHELL_VARS: [&str; 7] = [
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "COMSPEC",
    "TEMP",
    "TMP",
    "USERPROFILE",
];

/// How many questions of the approver may wait for the loop: the gate asks one at a time.
const ASKS: usize = 4;

/// The folder of the state directory the editor's files are made in.
const EDITOR_DIR: &str = "tmp";

/// Why the chat stopped after it took the terminal.
#[derive(Debug)]
pub(crate) enum ChatError {
    /// The terminal could not be taken, written or given back.
    Terminal(io::Error),
    /// The terminal could not be read.
    Input(io::Error),
    /// The signals that end the chat could not be listened for.
    Signals(io::Error),
    /// A run's task failed inside (a defect in tongs).
    Task(JoinError),
}

impl ChatError {
    /// Whether this is a write refused because a panic gave the terminal back: a consequence of that panic, never
    /// its cause.
    pub(crate) fn is_given_back(&self) -> bool {
        match self {
            Self::Terminal(error) => term::is_given_back(error),
            Self::Input(_) | Self::Signals(_) | Self::Task(_) => false,
        }
    }

    /// The exit code of this error.
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Terminal(_) | Self::Input(_) => Exit::Output,
            Self::Signals(_) | Self::Task(_) => Exit::Internal,
        }
    }
}

impl fmt::Display for ChatError {
    /// `<name>: <what> — <next step>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Terminal(error) => write!(
                f,
                "terminal_failed: the terminal could not be drawn on: {error} — run `reset` if it looks wrong, then start the chat again with --session ID"
            ),
            Self::Input(error) => write!(
                f,
                "input_failed: the terminal could not be read: {error} — start the chat again with --session ID"
            ),
            Self::Signals(error) => write!(
                f,
                "signals_failed: the command could not listen for Ctrl-C and hang-ups: {error} — report this as a tongs defect"
            ),
            Self::Task(error) => write!(
                f,
                "run_task_failed: a run's task failed: {error} — report this as a tongs defect; the journal holds what was written"
            ),
        }
    }
}

impl std::error::Error for ChatError {}

/// The theme `--theme` or the config file's `theme` names; dark when neither does.
fn theme(given: Option<&Setting>) -> Result<Theme, Failure> {
    match given {
        None => Ok(Theme::Dark),
        Some(setting) => match setting.value.as_str() {
            "dark" => Ok(Theme::Dark),
            "light" => Ok(Theme::Light),
            other => Err(Failure::Theme {
                given: other.to_owned(),
                origin: setting.origin.clone(),
            }),
        },
    }
}

/// The shell's environment: the listed variables that are set and are text.
pub(crate) fn shell_env(env: Env<'_>) -> ShellEnv {
    ShellEnv::new(SHELL_VARS.iter().filter_map(|name| {
        env(name)
            .and_then(|value| value.into_string().ok())
            .map(|value| (*name, value))
    }))
}

/// The person's home folder, which the chat writes folders under as `~`.
pub(crate) fn home(env: Env<'_>) -> Option<String> {
    env("HOME")
        .and_then(|home| home.into_string().ok())
        .filter(|home| !home.is_empty())
}

/// The folder the chat works in, and whether the person named it. What the line the chat ends with repeats is read off
/// the variant ([`Chosen::named`]), so a folder the person did not name cannot be written as a `--work` they typed.
#[derive(Debug)]
enum Chosen {
    /// `--work` named it.
    Named(WorkFolder),
    /// It is the current directory, which a command typed there finds again by itself.
    Current(WorkFolder),
}

impl Chosen {
    /// The folder, granted.
    const fn folder(&self) -> &WorkFolder {
        match self {
            Self::Named(work) | Self::Current(work) => work,
        }
    }

    /// The folder as `--work` repeats it: its first root when the person named it, none when it is the current
    /// directory.
    fn named(&self) -> Option<String> {
        match self {
            Self::Named(work) => work.roots().into_iter().next(),
            Self::Current(_) => None,
        }
    }
}

/// The work folder: `--work`, else the current directory as `here` reads it ([`Current`], the one owner of that).
///
/// # Errors
///
/// [`Failure::Work`] when `--work` names a folder that cannot be granted; for the current directory, what
/// [`Current::required`] refuses.
fn work_folder(given: Option<&Path>, here: Here<'_>) -> Result<Chosen, Failure> {
    if let Some(path) = given {
        return WorkFolder::new([path])
            .map(Chosen::Named)
            .map_err(|error| Failure::Work {
                error,
                asker: Asker::Chat,
            });
    }
    let current = Current::read(here);
    let (_, work) = current.required(Asker::Chat)?;
    Ok(Chosen::Current(work.clone()))
}

/// How the chat's session begins, with what that needs, settled before the terminal is taken.
enum Start {
    /// A new session in the work folder, whose header's system text the project file may give.
    New(Project, WorkFolder),
    /// A session saved before, admitted to the work folder: its header is in its journal and is not made again, so no
    /// project file is read for it and this variant has nowhere to hold one.
    Reopen(Admitted),
}

/// How the session `opening` asks for begins: the project file read for a new one, the id parsed for a saved one and
/// checked against `work`'s folder, the session of that folder `--continue` names found in `journal`, whose store names
/// this process `holder`.
///
/// # Errors
///
/// [`Failure::ProjectFile`] for a project file that is there and cannot be used; [`Failure::SessionId`] for an id that
/// is not one; [`Failure::OtherFolder`] or [`Failure::FolderNotRecorded`] for a saved session that was not started in
/// `work`'s folder, unless `--here` says to open it anyway, and [`Failure::Open`] for one whose journal cannot be read;
/// [`Failure::List`] or [`Failure::NoSessionToContinue`] for `--continue`.
fn start(
    opening: &Opening,
    project: ProjectFile,
    work: &WorkFolder,
    root: &Path,
    journal: &Path,
    holder: Holder,
    runtime: &tokio::runtime::Runtime,
) -> Result<Start, Failure> {
    match opening {
        Opening::New => Project::read(project, root)
            .map(|project| Start::New(project, work.clone()))
            .map_err(Failure::ProjectFile),
        Opening::Resume { id, placing } => {
            let id = id.parse::<SessionId>().map_err(Failure::SessionId)?;
            match placing {
                Placing::HereAnyway => Ok(Start::Reopen(Admitted::anyway(id, work))),
                Placing::OnlyHere => runtime
                    .block_on(sessions::belongs_here(
                        &DirStore::new(journal, holder),
                        id,
                        work,
                    ))
                    .map(Start::Reopen),
            }
        }
        Opening::Continue => {
            let listed = runtime.block_on(sessions::read(journal, holder))?;
            sessions::latest(&listed, work).map(Start::Reopen)
        }
    }
}

impl Start {
    /// How the session was placed in the work folder: a new one is made in it, and a saved one was checked against it
    /// or opened with `--here`.
    const fn placing(&self) -> Placing {
        match self {
            Self::New(..) => Placing::OnlyHere,
            Self::Reopen(admitted) => admitted.how(),
        }
    }

    /// The session this start gives on `harness`: a new one made in its work folder with the project file's system
    /// text,
    /// or a saved one opened in the folder it was admitted to. With it, the transcript to replay and whether the
    /// session was reopened.
    ///
    /// # Errors
    ///
    /// [`Failure::Session`] when a new session cannot be made ([`Failure::SessionTooLarge`] when its header would be too
    /// large, which names the way out through the MCP servers); [`Failure::Open`] when a saved one cannot be opened
    /// (locked by another client, or its journal's errors). `servers` says which MCP tools a saved session's header
    /// lists that are not here now.
    async fn begin(
        self,
        harness: &Harness,
        servers: &Servers,
        engine: &EngineId,
        tools: Vec<String>,
    ) -> Result<(Session, restore::Replay, Began), Failure> {
        match self {
            Self::New(project, work) => {
                let mut spec = SessionSpec::new()
                    .engine(engine.clone())
                    .tools(tools)
                    .work(work);
                if let Some(system) = project.system_text() {
                    spec = spec.system(system);
                }
                let session = harness
                    .new_session(spec)
                    .await
                    .map_err(new_session_failure)?;
                Ok((session, restore::Replay::default(), Began::New))
            }
            Self::Reopen(admitted) => {
                // The chat has sent the engine no request yet: it holds what the journal says.
                let engine_holds = tree::held_by_engine(None, Some(admitted.session()));
                let (session, replay, held) =
                    runtime::open(harness, servers, admitted, engine_holds)
                        .await
                        .map_err(Failure::Open)?;
                Ok((session, replay, Began::Reopened(held)))
            }
        }
    }
}

/// The failure of a new session that could not be made: a header too large for a store to read is the chat's own
/// ([`Failure::SessionTooLarge`], whose text names the MCP servers as a way out), any other is [`Failure::Session`].
fn new_session_failure(error: SessionError) -> Failure {
    if matches!(
        error,
        SessionError::Journal(JournalError::HeaderTooLarge { .. })
    ) {
        Failure::SessionTooLarge(error)
    } else {
        Failure::Session(error)
    }
}

/// How a session on screen came to be open: what the header's tongs hold and whether the resume card is shown follow from
/// it, so neither is stored beside it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Began {
    /// It was just made: it holds no conversation.
    New,
    /// It was saved before, and the engine holds this much of it.
    Reopened(Held),
}

/// Runs `tongs chat`: refuses what it can before the terminal is taken, then chats until quit or a signal, and writes
/// the session's id to `out` once the terminal is given back.
///
/// # Errors
///
/// A [`Failure`] naming the flag, the endpoint, the session or the terminal that refused; [`Failure::Chat`] when the
/// chat failed after it took the terminal (which is given back first).
pub(crate) fn chat(
    args: &ChatArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: Process,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let Process { os, holder } = process;
    let settings = config::settings(os, args.config.as_deref(), &args.flags(), env)
        .map_err(Failure::ConfigFile)?;
    let theme = theme(settings.theme.as_ref())?;
    let endpoint = settings
        .endpoint
        .as_ref()
        .map(|setting| setting.value.clone())
        .ok_or(Failure::NoEndpoint)?;
    let (facts, config) = engine_config(&settings, env)?;
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let chosen = work_folder(args.work.as_deref(), here)?;
    // The flags that placed this chat, repeated by every command it prints that starts a chat like it.
    let placement = Placement::new(
        chosen.named(),
        args.config.as_deref(),
        args.state_dir.as_deref(),
    );
    let work = chosen.folder().clone();
    let root = work.roots().into_iter().next().unwrap_or_default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let journal = state.join(SESSIONS);
    let start = start(
        &args.opening,
        args.project,
        &work,
        Path::new(&root),
        &journal,
        holder,
        &runtime,
    )?;
    // How the session is placed in the work folder, for the line the chat ends with.
    let placed = start.placing();
    let home = home(env);
    let folder = map::under_home(&root, home.as_deref());
    let look = look_of(env, theme, settings.reduced_motion, settings.notify)?;
    // The debug build's seam for the panic hook's pty test, read here with the rest of the environment.
    #[cfg(debug_assertions)]
    let seam = term::Seam::new(env(term::SEAM_VAR));
    let editing = editing_of(env, &state, holder);
    let (shell, mcp) = tools_of(args, &settings, env);
    let cols = look.cols;
    let ran = runtime.block_on(async {
        let mut signals =
            Signals::new().map_err(|error| Failure::Chat(ChatError::Signals(error)))?;
        // The connect can wait as long as the engine's first-byte bound (a server that took the connection and is loading
        // its model answers nothing), so a signal that comes meanwhile ends the chat with its exit: it is not swallowed by
        // the listener, and not left queued to cancel the servers' start.
        let engine = match signals.or_exit(OpenAi::connect(config)).await {
            Ok(connected) => connected.map_err(Failure::Connect)?,
            Err(exit) => return Ok(Err(exit)),
        };
        let servers = match started(&mcp, cols, &mut signals, out).await? {
            Started::Ready(servers) => Arc::new(servers),
            Started::Ended(exit) => return Ok(Err(exit)),
        };
        // From here the servers run, and every way out of this block ends them gracefully: the part that can fail returns
        // its result, whatever it is, and the shutdown follows it. (A panic ends them as their handles are dropped.)
        let chatted = async {
            let engine_id = engine.id().clone();
            let (harness, store, names, asks) = harness_of(
                engine,
                facts,
                &journal,
                holder,
                args.no_tools,
                shell,
                &servers,
            )?;
            let (session, replay, began) = start
                .begin(&harness, &servers, &engine_id, names.clone())
                .await?;
            let first = session.id();
            let header = controller::Header {
                model: engine_id.served_model.as_str().to_owned(),
                engine: served_by(&engine_id.backend, &endpoint),
                folder,
            };
            let live = runtime::Live {
                signals: &mut signals,
                opening: controller::Opening {
                    session: session.id(),
                    header,
                    began,
                    home,
                    replay,
                    notes: servers.start_rows(),
                },
                session,
                asks,
                look,
                editing,
                #[cfg(debug_assertions)]
                seam,
                saved: runtime::Saved {
                    harness,
                    store,
                    engine: engine_id,
                    work,
                    fixed: runtime::Fixed::of(args, &settings, root, names, &placement),
                    servers: Arc::clone(&servers),
                },
            };
            let (id, exit) = runtime::run(live).await;
            Ok::<_, Failure>((first, id, exit))
        }
        .await;
        let shutdown = ended(&servers, cols, &mut signals, out).await;
        let (first, id, exit) = chatted?;
        Ok::<_, Failure>(Ok(Chatted {
            first,
            id,
            exit,
            shutdown: shutdown?,
        }))
    })?;
    let chatted = match ran {
        Ok(chatted) => chatted,
        // A signal ended the chat before it opened a session (the engine's connect, the servers' start): there is no
        // session to name.
        Err(exit) => return Ok(exit),
    };
    // The id is printed whatever the chat's end, so a chat that failed can be reopened where it stopped; it is the
    // session open at the end, which one chosen in the list may have taken the first's place as. A session chosen in
    // the list is the work folder's own, so `--here` is repeated only for the one this chat opened with it.
    let resume = Resume::after(chatted.id, chatted.first, placed, &placement, Shell::HOST);
    writeln!(out, "{resume}").map_err(Failure::Output)?;
    settled(chatted.exit, chatted.shutdown)
}

/// The person's editor: `$VISUAL`, then `$EDITOR`, read once here with the rest of the environment, and the folder of the
/// chat's own that its files are made in; what an earlier chat that was killed left in that folder (its files' locks are
/// let go) is swept: the prompt text it held.
fn editing_of(env: Env<'_>, state: &Path, holder: Holder) -> editor::Editing {
    let editing = editor::Editing {
        editor: editor::Editor::of(env("VISUAL"), env("EDITOR")),
        dir: state.join(EDITOR_DIR),
        holder,
    };
    editor::sweep(&editing.dir);
    editing
}

/// The `shell` tool's configuration and the MCP servers to start: the variables a `shell` command gets are the ones an MCP
/// server gets beside its own.
fn tools_of(args: &ChatArgs, settings: &Resolved, env: Env<'_>) -> (ShellConfig, Mcp) {
    let allowed = shell_env(env);
    let shell = ShellConfig {
        env: allowed.clone(),
        ..ShellConfig::default()
    };
    (shell, Mcp::of(args, settings, allowed))
}

/// What [`harness_of`] makes: the harness, the store its journals are in, the names of the tools every session of the chat
/// is made with, and the receiving end of the approver's questions.
type Made = (
    Harness,
    Arc<DirStore>,
    Vec<String>,
    mpsc::Receiver<approver::Ask>,
);

/// The harness the chat's sessions are made on: the engine and its facts, the tools (the built-in ones and the MCP
/// servers', unless `--no-tools`), and the store the journals are in.
///
/// # Errors
///
/// [`Failure::Ids`], [`Failure::Tools`] or [`Failure::Config`] for what cannot be made.
fn harness_of(
    engine: OpenAi,
    facts: EngineFacts,
    journal: &Path,
    holder: Holder,
    no_tools: bool,
    shell: ShellConfig,
    servers: &Servers,
) -> Result<Made, Failure> {
    let engine_id = engine.id().clone();
    let store = Arc::new(DirStore::new(journal, holder));
    let ids = RandomIds::new().map_err(Failure::Ids)?;
    let (asks_sent, asks) = mpsc::channel(ASKS);
    let harness = HarnessConfig::new(Arc::clone(&store) as _, Arc::new(ids))
        .engine(Arc::new(engine))
        .facts(engine_id, facts)
        .fact_store(Arc::clone(&store) as _);
    let (harness, names) = if no_tools {
        (harness, Vec::new())
    } else {
        with_tools(harness, shell, asks_sent, servers)?
    };
    let harness = Harness::new(harness).map_err(Failure::Config)?;
    Ok((harness, store, names, asks))
}

/// `harness` with the built-in tools and then the MCP servers' (in the order of the servers' names), whose approvals the
/// person answers through `asks`, and the tools' names: the list every session of the chat is made with.
fn with_tools(
    harness: HarnessConfig,
    shell: ShellConfig,
    asks: mpsc::Sender<approver::Ask>,
    servers: &Servers,
) -> Result<(HarnessConfig, Vec<String>), Failure> {
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).map_err(Failure::Tools)?;
    // The servers' tools have unique registered names ([`Servers`] leaves out the tool of the later server when two make
    // one name, and says so), and no MCP name is a built-in's: a refusal here is a defect in tongs.
    for tool in servers.tools() {
        registry
            .register(Arc::clone(tool))
            .map_err(Failure::Tools)?;
    }
    let names = registry
        .specs()
        .map(|spec| spec.name().as_str().to_owned())
        .collect();
    let toolset = Toolset::new(
        registry,
        Arc::new(approver::TerminalApprover::new(asks)),
        Arc::new(LocalExecutor::default()),
    )
    .shell(shell);
    Ok((harness.tools(toolset), names))
}

/// What the chat starts MCP servers from: the flag that turns them off, the servers the config file lists, and the
/// variables they get beside their own.
struct Mcp {
    /// Why none is started, when a flag says so.
    off: Option<Off>,
    /// The file's servers.
    listed: Vec<McpServer>,
    /// The allow-list the `shell` tool gets.
    env: ShellEnv,
}

impl Mcp {
    /// What `args` and the config file say of the servers: a flag turns them off (`--no-mcp` first, since it names itself;
    /// `--no-tools` lists no tool at all, so no server's either), else the file's are listed.
    fn of(args: &ChatArgs, settings: &Resolved, env: ShellEnv) -> Self {
        let off = if args.mcp == McpUse::Off {
            Some(Off::NoMcp)
        } else if args.no_tools {
            Some(Off::NoTools)
        } else {
            None
        };
        Self {
            off,
            listed: settings.mcp_servers.clone(),
            env,
        }
    }
}

/// A chat that ran: the session it opened with, the one open at the end, how it ended, and how ending its MCP servers went.
struct Chatted {
    first: SessionId,
    id: SessionId,
    exit: Result<Exit, ChatError>,
    shutdown: Shutdown,
}

/// What a chat's exit is once its servers are ended: a signal that cut the shutdown short is the exit of a chat that ended
/// well; an error the chat ended with is reported as itself, and its exit is its own.
///
/// # Errors
///
/// [`Failure::Chat`] when the chat ended with an error.
fn settled(exit: Result<Exit, ChatError>, shutdown: Shutdown) -> Result<Exit, Failure> {
    match (exit, shutdown) {
        (Ok(_), Shutdown::Cut(signal)) => Ok(signal),
        (Ok(exit), Shutdown::Finished) => Ok(exit),
        (Err(error), Shutdown::Finished | Shutdown::Cut(_)) => Err(Failure::Chat(error)),
    }
}

/// Starts the servers `mcp` names, all at the same time, before the terminal is taken. A server that cannot start is an
/// outcome the chat says by name in its transcript; it does not end the chat. One line naming the servers being started,
/// no wider than the terminal, is on the screen while they start and is erased when the start ends, so what stays on the
/// screen is the chat's own opening; the first Ctrl-C cancels the starts ([`Servers::start_until`]).
///
/// # Errors
///
/// [`Failure::McpName`] for a listed name the MCP client refuses; [`Failure::Output`] when the line cannot be written.
async fn started(
    mcp: &Mcp,
    cols: u16,
    signals: &mut Signals,
    out: &mut dyn Write,
) -> Result<Started, Failure> {
    if let Some(why) = mcp.off {
        return Ok(Started::Ready(Servers::off(why)));
    }
    let said = !mcp.listed.is_empty();
    if said {
        let names: Vec<&str> = mcp
            .listed
            .iter()
            .map(|server| server.name.as_str())
            .collect();
        write!(out, "{}", mcp::starting_line(&names, cols))
            .and_then(|()| out.flush())
            .map_err(Failure::Output)?;
    }
    let started = Servers::start_until(&mcp.listed, &mcp.env, signals).await;
    if said {
        // Back to the line's start and the line cleared: the terminal is a terminal (the chat refused any other before this),
        // and the cursor is where the line left it, on the line.
        write!(out, "{}", mcp::STARTING_ERASED)
            .and_then(|()| out.flush())
            .map_err(Failure::Output)?;
    }
    started.map_err(Failure::McpName)
}

/// Ends the servers on the way out of the chat, gracefully, with the signals still listened for: a signal that comes while
/// it waits ends the wait at once. When a server did not exit when its input was closed, one line on the terminal the
/// chat gave back names the servers it is waiting for, no wider than the terminal ([`Servers::shutdown_until`] decides
/// that by where the shutdown stands, never by how long it has taken).
///
/// # Errors
///
/// [`Failure::Output`] when the line cannot be written.
async fn ended(
    servers: &Servers,
    cols: u16,
    signals: &mut Signals,
    out: &mut dyn Write,
) -> Result<Shutdown, Failure> {
    servers
        .shutdown_until(signals, |waiting| {
            let names: Vec<&str> = waiting.iter().map(|name| name.as_str()).collect();
            writeln!(out, "{}", mcp::ending_line(&names, cols)).and_then(|()| out.flush())
        })
        .await
        .map_err(Failure::Output)
}

/// What the UI looks like on the terminal this process has: refused by name when standard input and output are not both
/// one, or when `TERM` names one that cannot move the cursor; else its size, the colours its environment allows, and
/// `theme` and the motion the person asked for. Nothing is written to the terminal and it is not taken.
fn look_of(
    env: Env<'_>,
    theme: Theme,
    reduced_motion: bool,
    notify: Notify,
) -> Result<runtime::Look, Failure> {
    if !term::is_terminal() {
        return Err(Failure::NotATerminal);
    }
    let terminal = facts::Facts::read(env);
    if terminal.dumb() {
        return Err(Failure::DumbTerminal {
            term: terminal.term,
        });
    }
    let (cols, rows) = term::size().map_err(|_| Failure::NotATerminal)?;
    Ok(runtime::Look {
        cols,
        rows,
        theme,
        depth: terminal.depth(),
        motion: if reduced_motion {
            Motion::Reduced
        } else {
            Motion::Full
        },
        notify,
    })
}

/// What the header names as serving the session: the backend the server declares, or the endpoint's host when it
/// declares none (a hosted API has no `/props`), so the header never says `unknown`.
fn served_by(backend: &str, endpoint: &str) -> String {
    if backend != "unknown" {
        return backend.to_owned();
    }
    let rest = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    let host = rest.split(['/', ':']).next().unwrap_or(rest);
    if host.is_empty() {
        backend.to_owned()
    } else {
        host.to_owned()
    }
}
