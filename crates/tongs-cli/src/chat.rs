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
mod composing;
mod context;
mod controller;
pub(crate) mod editor;
mod engines;
mod facts;
mod keys;
mod listing;
mod map;
mod memory;
mod notes;
mod restore;
mod resume;
mod runtime;
mod sandbox;
mod term;
#[cfg(test)]
mod tests;
mod todo;
mod tree;
mod workspace;

use std::fmt;
use std::io::{self, BufRead, IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinError;
use tongs_core::clock::SystemClock;
use tongs_core::engine::openai::{OpenAi, Wait};
use tongs_core::engine::{Engine, EngineId};
use tongs_core::entry::EngineEntry;
use tongs_core::facts::EngineFacts;
use tongs_core::hooks::Hooks;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::journal::JournalError;
use tongs_core::memory::Notebook;
use tongs_core::outbox::Outbox;
use tongs_core::run::{
    Harness, HarnessConfig, Limits, STREAM_IDLE, Session, SessionError, SessionSpec, TokioTimer,
    Toolset,
};
use tongs_core::sight::Sight;
use tongs_core::skills::SkillCatalog;
use tongs_core::store::{DirStore, Holder};
use tongs_core::tools::{
    AllPermit, Approver, CheckTable, ForgetTool, HeldEnv, LocalExecutor, ModeSeat, PageCheck,
    PageSeat, PersonEnv, Protected, RememberTool, Rules, RunsAs, SchemaSubset, ShellConfig,
    ShellEnv, SkillTool, StopChecks, TellTool, TodoTool, Toolbox,
};
use tongs_core::wire::{ReasoningRule, WireProfile};
use tongs_core::workfolder::{Access, WorkFolder};
use tongs_tui::{Held, Motion, Notify, SandboxShown, Scheme, Theme, parse_theme};

pub(crate) use context::{Context, Window, unlisted_row};
pub(crate) use controller::{Finish, Unworked};
pub(crate) use engines::{Placed, Unplaced};
pub(crate) use keys::KEYS;
pub(crate) use map::{Mapper, Now, Running, retry_why, under_home};
pub(crate) use term::is_terminal;

use self::context::info_rows;
pub(crate) use self::engines::Basis;
use self::engines::Engaged;
use self::resume::{Placement, Resume};
use crate::adddir::AddDir;
use crate::app::current::Current;
use crate::app::project::Project;
use crate::app::{Env, Here, Process, SESSIONS};
use crate::args::{ChatArgs, McpUse, Opening, Placing};
use crate::config::{self, KeyboardProbe, McpServer, Resolved, Setting, TodoListing};
use crate::effort::Settled;
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::loading;
use crate::mail::Mail;
use crate::mcp::{self, Off, Servers, Shutdown, Started};
use crate::memory::notebook_of;
use crate::printed::Shell;
use crate::reach;
use crate::sessions::{self, Admitted};
use crate::signals::Signals;
use crate::situation::{Also, Today};
use crate::state_dir::{self, Os};
use crate::system::{Base, Choice, Listing, Parts};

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

/// Ends `runtime`, waiting at most `grace` for what it still has on the blocking pool: a walk or a write that does not
/// end (a directory read that hangs) does not keep a quit from ending. What is still out when `grace` runs out ends
/// with the process.
pub(crate) fn end_runtime(runtime: tokio::runtime::Runtime, grace: Duration) {
    runtime.shutdown_timeout(grace);
}

/// The longest the chat's end waits for what its runtime still has on the blocking pool: a directory read that does not
/// return, a history write behind a lock another process holds. A blocking call cannot be cancelled, and dropping a
/// runtime waits for it without a bound, so the end is bounded here ([`tokio::runtime::Runtime::shutdown_timeout`]) and
/// the process ends with the call still out.
// PIN(2026-12-11): design value, not measured. The history write has had its own wait ([`runtime::HISTORY_FLUSH`]) by
// the time this runs, and the walk stops at its next name when its future is dropped, so this is only for a call that
// never returns.
pub(crate) const BLOCKING_GRACE: Duration = Duration::from_secs(1);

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

/// The theme and colour scheme `--theme` or the config file's `theme` names; dark forge when neither does.
pub(crate) fn theme(given: Option<&Setting>) -> Result<(Theme, Scheme), Failure> {
    match given {
        None => Ok((Theme::Dark, Scheme::Forge)),
        Some(setting) => parse_theme(setting.value.as_str()).ok_or_else(|| Failure::Theme {
            given: setting.value.clone(),
            origin: setting.origin.clone(),
        }),
    }
}

/// What the names `--shell-env` and the file's `shell_env` asked for came to against this process's environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShellNames {
    /// The asked names that are set, and text, so the shell has them besides its default ones; in the order asked.
    pub(crate) passed: Vec<String>,
    /// The asked names that are not set or are not text: left out, and said once ([`ShellNames::row`]).
    pub(crate) skipped: Vec<String>,
}

impl ShellNames {
    /// The line that names the skipped names, when there are any: a name that is not set is no error, since the same
    /// config file serves a machine that has the variable and one that has not.
    pub(crate) fn row(&self) -> Option<String> {
        if self.skipped.is_empty() {
            return None;
        }
        let (verb, it) = if self.skipped.len() == 1 {
            ("is", "it")
        } else {
            ("are", "them")
        };
        Some(format!(
            "shell_env_not_set: {} {verb} not set (or not text) in tongs's environment, so the shell does not get {it} — export {it} before starting tongs, or drop {it} from --shell-env and the config file's `shell_env`",
            self.skipped.join(", ")
        ))
    }
}

/// The shell's environment: the default variables that are set and are text, then each name in `asked` that is set and is
/// text (design §7.5). A name already among the default ones is not asked twice; one that is not set or not text is in
/// [`ShellNames::skipped`] and never an error. Names are all that is kept of the asked ones: the values are read here, for
/// the commands' environment, and go no further.
pub(crate) fn shell_env(env: Env<'_>, asked: &[String]) -> (ShellEnv, ShellNames) {
    let text = |name: &str| env(name).and_then(|value| value.into_string().ok());
    let mut vars: Vec<(String, String)> = SHELL_VARS
        .iter()
        .filter_map(|name| text(name).map(|value| ((*name).to_owned(), value)))
        .collect();
    let mut names = ShellNames::default();
    for name in asked {
        if SHELL_VARS.contains(&name.as_str()) || names.passed.contains(name) {
            continue;
        }
        match text(name) {
            Some(value) => {
                vars.push((name.clone(), value));
                names.passed.push(name.clone());
            }
            None => names.skipped.push(name.clone()),
        }
    }
    (ShellEnv::new(vars), names)
}

/// The person's home folder, which the chat writes folders under as `~` and the file tools open a `~` path under, by
/// the platform's rule: `HOME` where it is set and is text; on Windows, `USERPROFILE` when `HOME` is not (2026-12-13:
/// before, `HOME` alone was read, so a Windows session whose environment named only `USERPROFILE` refused every `~`
/// path as `no_home`). A variable that is unset, empty or not text is none.
pub(crate) fn home_for(os: Os, env: Env<'_>) -> Option<String> {
    let read = |name: &str| {
        env(name)
            .and_then(|home| home.into_string().ok())
            .filter(|home| !home.is_empty())
    };
    match os {
        Os::Unix | Os::Macos => read("HOME"),
        Os::Windows => read("HOME").or_else(|| read("USERPROFILE")),
    }
}

/// The folder the chat (or `tongs run PROMPT`) works in, and whether the person named it. What the line the chat ends
/// with repeats is read off the variant ([`Chosen::named`]), so a folder the person did not name cannot be written as a
/// `--work` they typed.
#[derive(Debug)]
pub(crate) enum Chosen {
    /// `--work` named it.
    Named(WorkFolder),
    /// It is the current directory, which a command typed there finds again by itself.
    Current(WorkFolder),
}

impl Chosen {
    /// The folder, granted.
    pub(crate) const fn folder(&self) -> &WorkFolder {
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

/// The work folder: `--work`, else the current directory as `here` reads it ([`Current`], the one owner of that), with the
/// folders `adds` grant beside it (a relative one starts at the work folder).
///
/// # Errors
///
/// [`Failure::Work`] when `--work` names a folder that cannot be granted; for the current directory, what
/// [`Current::required`] refuses; [`Failure::AddDir`] for a folder of `adds` that cannot be granted beside it.
pub(crate) fn work_folder(
    given: Option<&Path>,
    here: Here<'_>,
    adds: &[AddDir],
) -> Result<Chosen, Failure> {
    let chosen = if let Some(path) = given {
        WorkFolder::new([path])
            .map(Chosen::Named)
            .map_err(|error| Failure::Work {
                error,
                asker: Asker::Chat,
            })?
    } else {
        let current = Current::read(here);
        let (_, work) = current.required(Asker::Chat)?;
        Chosen::Current(work.clone())
    };
    let Some(first) = chosen.folder().roots().into_iter().next() else {
        return Ok(chosen);
    };
    if adds.is_empty() {
        return Ok(chosen);
    }
    let beside = adds
        .iter()
        .map(|dir| (dir.place(Path::new(&first)), dir.access));
    let granted = WorkFolder::granting(
        std::iter::once((PathBuf::from(&first), Access::ReadWrite)).chain(beside),
    )
    .map_err(Failure::AddDir)?;
    Ok(match chosen {
        Chosen::Named(_) => Chosen::Named(granted),
        Chosen::Current(_) => Chosen::Current(granted),
    })
}

/// The folders granted beside the work folder's first root, as `PATH` or `PATH:ro`, for the place note.
pub(crate) fn folders_text(work: &WorkFolder) -> Vec<String> {
    work.added()
        .into_iter()
        .map(|added| match added.access {
            Access::ReadWrite => added.path.to_string(),
            Access::ReadOnly => format!("{}:ro", added.path),
        })
        .collect()
}

/// How the chat's session begins, with what that needs, settled before the terminal is taken. `tongs run PROMPT` begins
/// its session the same way.
pub(crate) enum Start {
    /// A new session in the work folder, whose header's system text the `system` setting and the project file make.
    New(Parts, WorkFolder),
    /// A session saved before, admitted to the work folder: its header is in its journal and is not made again, so no
    /// project file is read for it and this variant has nowhere to hold one.
    Reopen(Admitted),
}

impl Start {
    /// Attaches the discovered skills block to a new session's system text; a reopened session keeps the header it was
    /// made with.
    pub(crate) fn with_skills(self, catalog: &SkillCatalog) -> Self {
        match self {
            Self::New(parts, work) => Self::New(
                parts.with_skills(catalog.system_block(), catalog.listed.len()),
                work,
            ),
            Self::Reopen(admitted) => Self::Reopen(admitted),
        }
    }

    /// What the person is told of which project file a new session was made from, where it is not the plain case of an
    /// `AGENTS.md` alone ([`Parts::project_notice`]); nothing for a saved session, which reads no file.
    pub(crate) fn project_notice(&self) -> Option<String> {
        match self {
            Self::New(parts, _) => parts.project_notice(),
            Self::Reopen(_) => None,
        }
    }

    /// What the person is told of the reply language a new session was made with ([`Parts::language_notice`]); nothing
    /// for a saved session, whose header keeps the text it was made with whatever the settings say now.
    pub(crate) fn language_notice(&self) -> Option<String> {
        match self {
            Self::New(parts, _) => parts.language_notice(),
            Self::Reopen(_) => None,
        }
    }
}

/// How the session `opening` asks for begins: the project file read for a new one, the id parsed for a saved one and
/// checked against `work`'s folder, the session of that folder `--continue` names found in `journal`, whose store names
/// this process `holder`.
///
/// # Errors
///
/// [`Failure::ProjectFile`] for a project file that is there and cannot be used, [`Failure::SystemFile`] for a file the
/// `system` setting names that cannot (both before any request); [`Failure::SessionId`] for an id that
/// is not one; [`Failure::OtherFolder`] or [`Failure::FolderNotRecorded`] for a saved session that was not started in
/// `work`'s folder, unless `--here` says to open it anyway, and [`Failure::Open`] for one whose journal cannot be read;
/// [`Failure::List`] or [`Failure::NoSessionToContinue`] for `--continue`.
pub(crate) fn start(
    opening: &Opening,
    choice: Choice<'_>,
    work: &WorkFolder,
    root: &Path,
    journal: &Path,
    holder: Holder,
    runtime: &tokio::runtime::Runtime,
) -> Result<Start, Failure> {
    match opening {
        Opening::New => {
            let base = Base::read(choice.system).map_err(Failure::SystemFile)?;
            let project = Project::read(choice.project, root).map_err(Failure::ProjectFile)?;
            Ok(Start::New(
                Parts::new(base, project, choice.language.cloned()),
                work.clone(),
            ))
        }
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
    /// The last `engine` entry of a saved session, read from its journal before it is opened; none for a new session and
    /// for one that holds no entry.
    pub(crate) fn left_on(
        &self,
        store: &DirStore,
        runtime: &tokio::runtime::Runtime,
    ) -> Option<EngineEntry> {
        match self {
            Self::New(..) => None,
            Self::Reopen(admitted) => {
                runtime.block_on(engines::last_entry(store, admitted.session()))
            }
        }
    }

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
    /// lists that are not here now. Nothing is written for a saved session: its journal is made to say which engine it runs
    /// on before its first request ([`engines::Placed::keep`]), so opening one only to read it changes nothing.
    async fn begin(
        self,
        harness: &Harness,
        servers: &Servers,
        engine: &EngineId,
        tools: Vec<String>,
        reasoning: ReasoningRule,
        effort: Settled,
    ) -> Result<(Session, restore::Replay, Began), Failure> {
        match self {
            Self::New(parts, work) => {
                let session =
                    new_session(harness, engine, tools, reasoning, effort, &parts, work).await?;
                Ok((session, restore::Replay::default(), Began::New))
            }
            Self::Reopen(admitted) => {
                // The chat has sent the engine no request yet: it holds what the journal says.
                let engine_holds = tree::held_by_engine(None, Some(admitted.session()));
                let (session, replay, held) =
                    runtime::open(harness, servers, admitted, engine_holds)
                        .await
                        .map_err(Failure::Open)?;
                // A reopened session goes on with the effort of its last request when the engine takes it, unless this start asked.
                crate::effort::apply(&session, &effort)?;
                Ok((session, replay, Began::Reopened(held)))
            }
        }
    }
}

/// A new session on `harness` in `work`, listing `tools`, whose header's system text `parts` make ([`Parts::text`]: the
/// chosen text for a session with or without tools, and the project file) and whose
/// requests are written under `reasoning` (the engine's entry in the config file says it, and a session keeps the rule it
/// starts with), each asking for `effort` when one is given ([`crate::effort`]): the one way a session is made, for the
/// chat's first and `/new` and for `tongs run PROMPT`.
///
/// # Errors
///
/// [`Failure::Session`], or [`Failure::SessionTooLarge`] when the header would be longer than a store reads.
pub(crate) async fn new_session(
    harness: &Harness,
    engine: &EngineId,
    tools: Vec<String>,
    reasoning: ReasoningRule,
    effort: Settled,
    parts: &Parts,
    work: WorkFolder,
) -> Result<Session, Failure> {
    let system = parts.text(Listing::of(&tools));
    let mut spec = SessionSpec::new()
        .engine(engine.clone())
        .tools(tools)
        .work(work)
        .wire(WireProfile {
            reasoning,
            ..WireProfile::default()
        });
    if let Some(system) = system {
        spec = spec.system(system);
    }
    spec = spec.reasoning(effort.reasoning.clone());
    if let Some(settings) = effort.settings()? {
        spec = spec.settings(settings);
    }
    harness.new_session(spec).await.map_err(new_session_failure)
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

/// How a session on screen came to be open: Gleed's pose in the header and whether the resume card is shown follow from
/// it, so neither is stored beside it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Began {
    /// It was just made: it holds no conversation.
    New,
    /// It was saved before, and the engine holds this much of it.
    Reopened(Held),
}

/// What the chat settles before it takes the terminal and starts the engine's connect: its settings, the folders it keeps
/// and works in, the session it opens, and its engines.
struct Prepared {
    holder: Holder,
    /// The theme and scheme the settings name.
    theme: (Theme, Scheme),
    /// The state directory.
    state: PathBuf,
    /// The journals' directory, in the state directory.
    journal: PathBuf,
    /// The flags that placed the chat, repeated by every command it prints that starts a chat like it.
    placement: Placement,
    work: WorkFolder,
    /// The work folder's root.
    root: String,
    /// The runtime the chat runs on.
    runtime: tokio::runtime::Runtime,
    /// The session it opens.
    start: Start,
    /// The engines: the first one's settings, and the ones a move can go to.
    engaged: Engaged,
    /// Where the date of a new session's place note comes from.
    today: Today,
    /// The Agent Skills discovered for this work folder and user config.
    skills: Arc<SkillCatalog>,
}

impl Prepared {
    /// Settles what `args`, the environment and the config file say, refusing what it can before the terminal is taken.
    ///
    /// # Errors
    ///
    /// A [`Failure`] naming the flag, the endpoint, the state directory, the work folder or the session that refused.
    fn of(
        args: &ChatArgs,
        env: Env<'_>,
        here: Here<'_>,
        process: &Process,
    ) -> Result<Self, Failure> {
        let Process {
            os, holder, today, ..
        } = *process;
        let settings = config::settings(os, args.config.as_deref(), &args.flags(), env)
            .map_err(Failure::ConfigFile)?;
        let theme = theme(settings.theme.as_ref())?;
        let basis = Basis::of_owing(settings, &args.flags(), env)?;
        let state =
            state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
        let chosen = work_folder(args.work.as_deref(), here, &basis.settings.add_dirs)?;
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
            Choice {
                project: args.project,
                system: &basis.settings.system_source(),
                language: basis.settings.language(),
            },
            &work,
            Path::new(&root),
            &journal,
            holder,
            &runtime,
        )?;
        // A reopened session continues on the engine it last ran on: the settings are resolved again on that engine, unless
        // the person named the engine (or the address) on the command line.
        let last = start.left_on(&DirStore::new(&journal, holder), &runtime);
        let mut engaged = Engaged::of(basis, last, args, os, env);
        engaged.basis.pay()?;
        let skills = Arc::new(crate::skills::discover(
            engaged.basis.settings.skills,
            args.no_tools,
            Path::new(&root),
            args.project,
            os,
            env,
        ));
        let start = start.with_skills(&skills);
        Ok(Self {
            holder,
            theme,
            state,
            journal,
            placement,
            work,
            root,
            runtime,
            start,
            engaged,
            today,
            skills,
        })
    }
}

/// Runs `tongs chat`: refuses what it can before the terminal is taken, then chats until quit or a signal, and writes
/// the session's id to `out` once the terminal is given back. A prompt of the chat that may be missing from the history
/// file is said in one line on `err` before it ([`runtime::Flushed::line`]); that line never changes the exit, and when
/// `err` cannot take it there is nowhere else to say it.
///
/// # Errors
///
/// A [`Failure`] naming the flag, the endpoint, the session or the terminal that refused; [`Failure::Chat`] when the
/// chat failed after it took the terminal (which is given back first).
pub(crate) fn chat(
    args: &ChatArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let Prepared {
        holder,
        theme,
        state,
        journal,
        placement,
        work,
        root,
        runtime,
        start,
        engaged,
        today,
        skills,
    } = Prepared::of(args, env, here, process)?;
    let mail = Mail::of(
        args.inbox.as_deref(),
        args.outbox.as_deref(),
        here,
        Asker::Chat,
    )?;
    let settings = &engaged.basis.settings;
    // How the session is placed in the work folder, for the line the chat ends with.
    let placed = start.placing();
    let home = home_for(process.os, env);
    let folder = map::under_home(&root, home.as_deref());
    let (theme, scheme) = theme;
    let look = look_of(
        env,
        theme,
        scheme,
        settings.reduced_motion,
        settings.notify,
        settings.keyboard_probe,
    )?;
    // The debug build's seam for the panic hook's pty test, read here with the rest of the environment.
    #[cfg(debug_assertions)]
    let seam = term::Seam::new(env(term::SEAM_VAR));
    let editing = editing_of(env, &state, holder, &process.person);
    let protected = protected_of(
        &work,
        settings.config_path.as_deref(),
        &state,
        here,
        &settings.frozen,
    )?;
    let (tools, mcp, sandbox, shell_names) = tools_of(
        args.all,
        args.mcp,
        args.no_tools,
        settings,
        env,
        Path::new(&root),
        protected,
    )?;
    // Memory on gives the session a notebook: its tools save into it, and the first message reads it into a note.
    let memory = notebook_of(settings.memory, &state, &root, today);
    let tools = tools
        .homed(home.clone())
        .remembering(memory.clone())
        .telling(mail.outbox())
        .with_skills(Some(Arc::clone(&skills)))
        .holding(&process.person);
    let hook_manager = init_chat_hooks(args, settings, env, &root, err)?;
    let hooks = hook_manager.hooks();
    let hook_start_rows = hook_manager.start_rows();
    let project_hooks_row = hook_manager.invalid_note();
    let afloat = Afloat {
        sandbox_row: sandbox.row(),
        project_hooks_row,
        hook_start_rows,
        hook_manager,
        hooks,
        shell_names,
        sandbox_shown: sandbox.shown(),
        args,
        engaged: &engaged,
        journal,
        holder,
        tools,
        folder,
        home,
        look,
        editing,
        #[cfg(debug_assertions)]
        seam,
        work,
        root,
        start,
        today,
        memory,
        mail,
        skills,
    };
    let sailed = runtime.block_on(sail(&mcp, afloat, out));
    end_runtime(runtime, BLOCKING_GRACE);
    let chatted = match sailed? {
        Ran::Chatted(chatted) => chatted,
        // A signal ended the chat before it opened a session (the engine's connect, the servers' start): there is no
        // session to name.
        Ran::Signalled(exit) => return Ok(exit),
    };
    // The id is printed whatever the chat's end, so a chat that failed can be reopened where it stopped; it is the
    // session open at the end, which one chosen in the list may have taken the first's place as. A session chosen in
    // the list is the work folder's own, so `--here` is repeated only for the one this chat opened with it. A chat that
    // moved to another engine of the config file repeats it as `--engine`, so the line starts it where it ended.
    let Sitting {
        first,
        id,
        moved,
        exit,
        history,
    } = chatted.sitting;
    // R4 reason: the line says a prompt may be missing from a file; it is not the chat's answer, and a standard error that
    // is gone has nowhere to take it. It never changes the exit.
    if let Some(line) = history.line(runtime::HISTORY_FLUSH) {
        writeln!(err, "{line}").ok();
    }
    let resume = Resume::after(id, first, placed, moved.as_deref(), &placement, Shell::HOST);
    // Both lines are the chat's output on the way out: the first that could not be written is what `settled` weighs.
    let left = chatted.said.and(writeln!(out, "{resume}"));
    settled(exit, chatted.shutdown, left)
}

/// Initializes the interactive chat's [`crate::hooks::project::HookManager`], prompting on stdin/stderr when
/// repository hooks await a trust decision.
fn init_chat_hooks(
    args: &ChatArgs,
    settings: &Resolved,
    env: Env<'_>,
    root: &str,
    err: &mut dyn Write,
) -> Result<crate::hooks::project::HookManager, Failure> {
    let (hook_shell_env, _) = shell_env(env, &settings.shell_env);
    let stdin = io::stdin();
    let mut stdin_lock = stdin.lock();
    let interactive = stdin_lock.is_terminal().then_some((
        &mut stdin_lock as &mut dyn BufRead,
        &mut *err as &mut dyn Write,
    ));
    crate::hooks::project::HookManager::init_chat(
        settings,
        hook_shell_env,
        PathBuf::from(root),
        root.to_owned(),
        args.trust_project_hooks.as_deref(),
        interactive,
    )
    .map_err(Failure::Hooks)
}

/// The places a write or a move asks about whatever the mode and the rules say, resolved once for this chat: `.git`
/// everywhere (and the directory a root `.git` link or `gitdir:` file leads to), and the config file in force and the
/// state directory when they lie inside the work folder; a move of a folder that holds one of the last three asks too.
/// A relative path (a flag's) starts at the current directory, as the person typed it.
///
/// # Errors
///
/// [`Failure::CurrentDir`] when a relative path needs the current directory and it cannot be read;
/// [`Failure::Protect`] when a place that might lie inside the work folder cannot be placed there: the chat does not
/// start with a protection it could not make; [`Failure::FrozenGlob`] when a frozen glob does not parse (each is
/// checked where it is read, so this is the core disagreeing with that check).
pub(crate) fn protected_of(
    work: &WorkFolder,
    config: Option<&Path>,
    state: &Path,
    here: Here<'_>,
    frozen: &[String],
) -> Result<Protected, Failure> {
    let absolute = |path: &Path| -> Result<PathBuf, Failure> {
        if path.is_absolute() {
            return Ok(path.to_path_buf());
        }
        let current = here().map_err(|error| Failure::CurrentDir {
            error,
            asker: Asker::Chat,
        })?;
        Ok(current.join(path))
    };
    let config = config.map(absolute).transpose()?;
    let state = absolute(state)?;
    let protected =
        Protected::new(work, config.as_deref(), Some(&state)).map_err(Failure::Protect)?;
    protected
        .with_frozen_globs(frozen)
        .map_err(Failure::FrozenGlob)
}

/// What the chat settled before it took the terminal, for the part that runs once the servers are up.
struct Afloat<'a> {
    args: &'a ChatArgs,
    /// The settings, the engine's facts and connect configuration, and the engines a move can go to.
    engaged: &'a Engaged,
    journal: PathBuf,
    holder: Holder,
    tools: Tools,
    /// The row the start line says about a sandbox the machine could not give, when it could not.
    sandbox_row: Option<String>,
    /// The notice printed when a repository-level hook file is invalid or a symlink.
    project_hooks_row: Option<String>,
    /// Start rows summarizing configured hooks and any untrusted repository hooks.
    hook_start_rows: Vec<String>,
    /// Live hooks manager for `/hooks`, `/hooks trust`, and `/hooks untrust`.
    hook_manager: crate::hooks::project::HookManager,
    /// User- and trusted-project lifecycle hooks (or `NoHooks`).
    hooks: Arc<dyn Hooks>,
    /// What the names `--shell-env` asked for came to: the passed ones go into the place note, the skipped ones are said
    /// with the start rows.
    shell_names: ShellNames,
    /// What the status rule says of it, by the same name.
    sandbox_shown: SandboxShown,
    folder: String,
    home: Option<String>,
    look: runtime::Look,
    editing: editor::Editing,
    #[cfg(debug_assertions)]
    seam: term::Seam,
    work: WorkFolder,
    root: String,
    start: Start,
    /// Where the date of a new session's place note comes from.
    today: Today,
    /// The notes files, when memory is on.
    memory: Option<Arc<Notebook>>,
    /// The inbox and the outbox the flags named.
    mail: Mail,
    /// The discovered Agent Skills for this chat.
    skills: Arc<SkillCatalog>,
}

impl Afloat<'_> {
    /// The rows a chat opens with before the session's own: the window and when the chat compacts, a model the server does not
    /// list, what the engine sees, the project file's notice, the reply language's notice and where the server is.
    fn opening_info(&self, engine: &OpenAi, window: Window) -> Vec<String> {
        let basis = &self.engaged.basis;
        let mut info = info_rows(
            window,
            basis.settings.compact_at,
            engine
                .unlisted()
                .map(|why| (&engine.id().served_model, why)),
            Sight::decide(basis.settings.vision, engine.declared_vision()),
        );
        info.extend(self.start.project_notice());
        info.extend(self.start.language_notice());
        info.extend(crate::skills::start_count_row(&self.skills));
        info.extend(self.hook_start_rows.iter().cloned());
        info.extend(reach::row(basis.config.endpoint(), basis.settings.show));
        info
    }

    /// The chat itself, on the servers that are up: the harness, the session this chat starts with, and the loop on the
    /// terminal, with `signals` lent to it. Whatever it returns, its caller ends the servers after it.
    ///
    /// # Errors
    ///
    /// [`Failure::Ids`], [`Failure::Tools`], [`Failure::Config`] for the harness; what [`Start::begin`] refuses for the
    /// session. A failure of the terminal or the input is the chat's own end ([`Sitting::exit`]), not a failure here.
    async fn sit(
        self,
        engine: OpenAi,
        servers: &Arc<Servers>,
        signals: &mut Signals,
    ) -> Result<Sitting, Failure> {
        let engine_id = engine.id().clone();
        // Read once, at the connect that made `engine`: what the server declared of its window.
        let window = Window::settle(self.engaged.basis.settings.context, engine.context_window());
        let mut info = self.opening_info(&engine, window);
        let asker = crate::effort::handle(&engine);
        let served = Served {
            engine,
            facts: self.engaged.basis.facts.clone(),
            vision: self.engaged.basis.settings.vision,
        };
        let (harness, store, names, asks, mode) = harness_of(
            served,
            &self.journal,
            self.holder,
            self.args.no_tools,
            self.tools,
            self.hooks,
            servers,
        )?;
        // The effort is settled with the facts kept for the engine, which the id the connect made known reads, with what the
        // server declared and, when neither says, one request to it: an ask that nothing learned takes is refused here,
        // before the first turn.
        let (effort, not_kept) = self
            .engaged
            .basis
            .effort_learned(&asker, &harness, &engine_id)
            .await?;
        info.extend(not_kept);
        let (session, replay, began) = self
            .start
            .begin(
                &harness,
                servers,
                &engine_id,
                names.clone(),
                self.engaged.basis.settings.reasoning,
                effort.clone(),
            )
            .await?;
        self.mail.begin(&session).await?;
        // What an engine that takes a thinking budget is asked for when nothing set an effort is said once, with what lifts it;
        // an engine nothing says takes one is said to be sent none.
        info.extend(crate::effort::default_row(&session, &effort).map_err(Failure::Open)?);
        let first = session.id();
        let mut notes = notes::wide_folder(&self.work, self.home.as_deref(), mode.as_deref())
            .into_iter()
            .collect::<Vec<_>>();
        notes.extend(self.sandbox_row);
        notes.extend(self.project_hooks_row);
        notes.extend(self.shell_names.row());
        notes.extend(crate::skills::skipped_rows(&self.skills));
        notes.extend(servers.start_rows());
        if !self.args.no_tools {
            notes.extend(servers.rule_rows(&self.engaged.basis.settings.rules, &names));
        }
        let folders = folders_text(&self.work);
        let header = controller::Header {
            model: engine_id.served_model.as_str().to_owned(),
            engine: served_by(&engine_id.backend, &self.engaged.basis.endpoint),
            folder: self.folder,
        };
        let live = runtime::Live {
            signals,
            opening: controller::Opening {
                session: session.id(),
                header,
                began,
                home: self.home,
                replay,
                info,
                notes: self.engaged.notes(&engine_id, notes),
            },
            session,
            asks,
            look: self.look,
            editing: self.editing,
            #[cfg(debug_assertions)]
            seam: self.seam,
            saved: runtime::Saved {
                harness,
                store,
                placed: engines::Placed::started(&self.engaged.basis, engine_id),
                engines: Arc::clone(&self.engaged.engines),
                work: self.work,
                fixed: runtime::Fixed {
                    also: Also {
                        shell_names: self.shell_names.passed,
                        folders,
                    },
                    effort,
                    mail: self.mail,
                    skills: self.skills,
                    hook_manager: Some(self.hook_manager),
                    ..runtime::Fixed::of(
                        self.args,
                        &self.engaged.basis.settings,
                        window,
                        self.root,
                        names,
                        self.today,
                        self.memory,
                    )
                },
                servers: Arc::clone(servers),
                mode,
                sandbox: self.sandbox_shown,
            },
        };
        let runtime::Ended {
            id,
            moved,
            exit,
            history,
        } = runtime::run(live).await;
        Ok(Sitting {
            first,
            id,
            moved,
            exit,
            history,
        })
    }
}

/// The part of the chat that needs the runtime: the engine's connect, the servers' start, the chat and the servers' end,
/// with the signals listened for through all of it.
///
/// # Errors
///
/// A [`Failure`] from the connect, the servers' names, the chat's setup ([`Afloat::sit`]) or the signals; the servers
/// that started are ended first.
async fn sail(mcp: &Mcp, afloat: Afloat<'_>, out: &mut dyn Write) -> Result<Ran, Failure> {
    let cols = afloat.look.cols;
    let mut signals = Signals::new().map_err(|error| Failure::Chat(ChatError::Signals(error)))?;
    // The connect can wait as long as the engine's first-byte bound (a server that took the connection and is loading
    // its model answers nothing, or says 503 "Loading model" until it is ready, which `connect_ready` waits out with one
    // live line), so a signal that comes meanwhile ends the chat with its exit: it is not swallowed by the listener, and
    // not left queued to cancel the servers' start. The terminal is not taken yet, so the way out is Ctrl-C, not Esc.
    let config = afloat.engaged.basis.config.clone();
    let wait = Wait {
        clock: &SystemClock,
        timer: &TokioTimer,
        limit: config.first_byte_limit(),
    };
    let mut line = loading::Line::new(&mut *out, config.endpoint().to_string(), cols);
    let connected = signals
        .or_exit(OpenAi::connect_ready(config, &wait, &mut |loading| {
            line.notice(loading);
        }))
        .await;
    let line_erased = line.finish();
    let engine = match connected {
        Ok(connected) => {
            let engine = connected
                .map_err(|error| Failure::connect(error, &afloat.engaged.basis.settings))?;
            line_erased.map_err(Failure::Output)?;
            engine
        }
        // A signal's exit outranks the failure to erase the line it ended.
        Err(exit) => return Ok(Ran::Signalled(exit)),
    };
    let Up { started, erased } = started(mcp, cols, &mut signals, out).await?;
    let servers = match started {
        Started::Ready(servers) => Arc::new(servers),
        // A signal's exit outranks the failure to erase the line it ended.
        Started::Ended(exit) => return Ok(Ran::Signalled(exit)),
    };
    // From here the servers run, and every way out of this block ends them gracefully: the part that can fail returns
    // its result, whatever it is, and the shutdown follows it. (A panic ends them as their handles are dropped.) A
    // terminal that cannot take the erasing of the start line is such a failure: the chat does not open on it.
    let sat = Box::pin(async {
        erased.map_err(Failure::Output)?;
        Box::pin(afloat.sit(engine, &servers, &mut signals)).await
    })
    .await;
    let Ending { shutdown, said } = ended(&servers, cols, &mut signals, out).await;
    Ok(Ran::Chatted(Chatted {
        sitting: sat?,
        shutdown,
        said,
    }))
}

/// The person's editor: `$VISUAL`, then `$EDITOR`, read once here with the rest of the environment, and the folder of the
/// chat's own that its files are made in; what an earlier chat that was killed left in that folder (its files' locks are
/// let go) is swept: the prompt text it held.
fn editing_of(env: Env<'_>, state: &Path, holder: Holder, person: &HeldEnv) -> editor::Editing {
    let editing = editor::Editing {
        editor: editor::Editor::of(env("VISUAL"), env("EDITOR")),
        dir: state.join(EDITOR_DIR),
        holder,
        person: person.clone(),
    };
    editor::sweep(&editing.dir);
    editing
}

/// What serves a session: the connected engine, its facts, and whether the config says it takes images.
pub(crate) struct Served {
    /// The connected engine.
    pub(crate) engine: OpenAi,
    /// What is known of it.
    pub(crate) facts: EngineFacts,
    /// The engine's `vision` in the config file, where it says one.
    pub(crate) vision: Option<bool>,
}

/// What the chat's tools are given besides their registry: the `shell` tool's configuration, whether mode `all` can be
/// chosen, the config file's rules, the parsers that read a file after a write, and the places a write asks about whatever
/// the mode and the rules say.
pub(crate) struct Tools {
    shell: ShellConfig,
    /// The parsers `write` and `edit` run on a file they changed: the built-in rows under the config file's `checks`.
    checks: CheckTable,
    /// The browser `page` and the page check open pages in, and whether the check is on.
    page: PageSeat,
    /// The checks the config file's `stop_checks` names, which the harness runs before it accepts the end of a turn.
    stop_checks: StopChecks,
    all: AllPermit,
    rules: Rules,
    protected: Protected,
    /// The notes files the `remember` and `forget` tools reach; none when memory is off, and then neither tool is listed.
    memory: Option<Arc<Notebook>>,
    /// The file the `tell` tool appends to; none without `--outbox`, and then the tool is not listed.
    outbox: Option<Arc<Outbox>>,
    /// Whether the `todo` tool is listed (the file's `todo`).
    todo: TodoListing,
    /// The discovered Agent Skills catalog; when empty or `None`, the `skill` tool is not registered.
    skills: Option<Arc<SkillCatalog>>,
    /// The person's home folder ([`home_for`]), which a path whose first component is `~` means to the file tools; none
    /// where the environment names none, and then such a path is refused by name.
    home: Option<String>,
}

impl Tools {
    /// These tools with the outbox of a session (`None` without `--outbox`): `tell` is registered after the memory tools,
    /// before the MCP servers' tools, so a session without one lists the tools it always did.
    pub(crate) fn telling(self, outbox: Option<Arc<Outbox>>) -> Self {
        Self { outbox, ..self }
    }

    /// These tools with the discovered Agent Skills catalog: `skill` is registered only when at least one skill is
    /// listed, after `tell` and before the MCP servers' tools.
    pub(crate) fn with_skills(self, skills: Option<Arc<SkillCatalog>>) -> Self {
        Self { skills, ..self }
    }

    /// These tools with the person's home folder, read by the caller with the platform's rule ([`home_for`]): a path
    /// whose first component is `~` means the file tools a folder under it.
    pub(crate) fn homed(self, home: Option<String>) -> Self {
        Self { home, ..self }
    }

    /// These tools with the notebook of a session (`None` when memory is off): `remember` and `forget` are registered
    /// after the built-in tools, before the MCP servers' tools.
    pub(crate) fn remembering(self, memory: Option<Arc<Notebook>>) -> Self {
        Self { memory, ..self }
    }

    /// These tools with the person's environment, which their own `!` lines are started with whole: this process's own
    /// holds only what a library reads (`launch`), so a line never inherits it.
    pub(crate) fn holding(mut self, person: &HeldEnv) -> Self {
        self.shell.person_env = PersonEnv::Held(person.clone());
        self
    }
}

/// The tools' configuration and the MCP servers to start (in `work`): the variables a `shell` command gets are the ones
/// an MCP server gets beside its own. `all` says whether mode `all` can be chosen; `mcp` and `no_tools` say which servers
/// start ([`Mcp::of`]).
///
/// This is also where the sandbox of the `shell` tool is settled, for the chat and for `tongs run PROMPT` alike: one rule
/// ([`sandbox::Held::open`]) reads the person's word and what this machine can enforce, once, and the state it settles
/// is what every command of the model runs under. The returned [`sandbox::Held`] owns the session's temp folder, so the
/// caller keeps it until its commands are over, and says the state it holds ([`sandbox::Held::row`]). The variables of the
/// environment the person asked the shell to get besides the default ones (`--shell-env`, the file's `shell_env`) are made
/// here too, and the names that were not set come back to be said ([`ShellNames`]). The person's home folder is not read
/// here: the caller gives it, by its platform's rule ([`home_for`], [`Tools::homed`]).
///
/// # Errors
///
/// [`Failure::Sandbox`] for a `--sandbox` word that is no level, [`Failure::SandboxTemp`] when the session's temp folder
/// cannot be made.
pub(crate) fn tools_of(
    all: AllPermit,
    mcp: McpUse,
    no_tools: bool,
    settings: &Resolved,
    env: Env<'_>,
    work: &Path,
    protected: Protected,
) -> Result<(Tools, Mcp, sandbox::Held, ShellNames), Failure> {
    let sandbox = sandbox::Held::open(no_tools, settings, env, &protected)?;
    let (allowed, names) = shell_env(env, &settings.shell_env);
    let shell = ShellConfig {
        env: allowed.clone(),
        ..ShellConfig::under(sandbox.state())
    };
    let tools = Tools {
        shell,
        checks: CheckTable::builtin().overridden_by(&settings.checks),
        page: page_seat(settings, env),
        stop_checks: settings.stop_checks.clone(),
        all,
        rules: settings.rules.clone(),
        protected,
        memory: None,
        outbox: None,
        todo: settings.todo,
        skills: None,
        // Read by the caller with the platform's rule and given after ([`Tools::homed`]).
        home: None,
    };
    Ok((
        tools,
        Mcp::of(mcp, no_tools, settings, allowed, work),
        sandbox,
        names,
    ))
}

/// The browser pages open in, as this machine and the settings name it, and whether the page check is on: the program
/// `$TONGS_BROWSER` or the file's `browser` names, else the first Chromium-family program on `PATH`, else (macOS) one in
/// `Applications`. Found once, when the tools are made.
fn page_seat(settings: &Resolved, env: Env<'_>) -> PageSeat {
    let check = match settings.page_check {
        crate::config::PageCheck::On => PageCheck::BeforeEnd,
        crate::config::PageCheck::Off => PageCheck::Off,
    };
    PageSeat::new(settings.browser_search(env).find(), sandbox::base_of(env))
        .with_check(check)
        .with_graphics(settings.browser_gpu.graphics())
        .running_as(runs_as())
}

/// Whether this process runs as root, where a Chromium browser starts only without its own sandbox.
#[cfg(unix)]
fn runs_as() -> RunsAs {
    if rustix::process::geteuid().is_root() {
        RunsAs::Root
    } else {
        RunsAs::User
    }
}

/// Whether this process runs as root: never asked off Unix.
#[cfg(not(unix))]
const fn runs_as() -> RunsAs {
    RunsAs::User
}

/// What [`harness_of`] makes: the harness, the store its journals are in, the names of the tools every session of the chat
/// is made with, the receiving end of the approver's questions, and the seat of the permission mode every session's gate
/// reads (none when the chat has no tools, where there is nothing to permit).
type Made = (
    Harness,
    Arc<DirStore>,
    Vec<String>,
    mpsc::Receiver<approver::Ask>,
    Option<Arc<ModeSeat>>,
);

/// The chat's turn limit: none in practice (a run of 4 294 967 295 model turns). `max_turns` bounds `tongs run` only.
const CHAT_TURNS: u32 = u32::MAX;

/// The harness every command that runs a session on an engine starts from, and the store it keeps the session in: one
/// directory holds the journals, the facts an engine's probe recorded and the images of a session (a blob file each,
/// beside its journal, whether or not the engine takes them: the session's sight decides what is sent, and the blobs are
/// what a reopened session sends again), and the engine comes with its facts and whether the config says it takes
/// images. The chat adds its tools and a person to ask, `tongs run PROMPT` its tools and none to ask, and each its own
/// limits; this is the one place that says what an engine's session is made of.
///
/// # Errors
///
/// [`Failure::Ids`] when the ids cannot be seeded.
pub(crate) fn engine_harness(
    served: Served,
    journal: &Path,
    holder: Holder,
) -> Result<(HarnessConfig, Arc<DirStore>), Failure> {
    let Served {
        engine,
        facts,
        vision,
    } = served;
    let engine_id = engine.id().clone();
    let store = Arc::new(DirStore::new(journal, holder));
    let ids = RandomIds::new().map_err(Failure::Ids)?;
    // Every command's stream may be silent for the idle limit and no longer; `tongs run PROMPT` replaces it with the
    // person's own (`idle_timeout`, `--idle-timeout`). The chat has no turn limit (docs/config.md, `max_turns`): the
    // person watching it stops a run with Esc, and a long task must not stop by itself at the harness's 100 turns.
    // `tongs run` and the script replace these limits with their own.
    let limits = Limits {
        idle: Some(STREAM_IDLE),
        turns: CHAT_TURNS,
        ..Limits::default()
    };
    let mut config = HarnessConfig::new(Arc::clone(&store) as _, Arc::new(ids))
        .limits(limits)
        .engine(Arc::new(engine))
        .facts(engine_id.clone(), facts)
        .fact_store(Arc::clone(&store) as _)
        .blob_store(Arc::clone(&store) as _);
    if let Some(vision) = vision {
        config = config.vision(engine_id, vision);
    }
    Ok((config, store))
}

/// The harness the chat's sessions are made on: the engine and its facts, the tools (the built-in ones and the MCP
/// servers', unless `--no-tools`), the store the journals and the images are in, and whether the config says the engine
/// takes images.
///
/// # Errors
///
/// [`Failure::Ids`], [`Failure::Tools`] or [`Failure::Config`] for what cannot be made.
fn harness_of(
    served: Served,
    journal: &Path,
    holder: Holder,
    no_tools: bool,
    tools: Tools,
    hooks: Arc<dyn Hooks>,
    servers: &Servers,
) -> Result<Made, Failure> {
    let (harness, store) = engine_harness(served, journal, holder)?;
    let harness = harness.hooks(hooks);
    let (asks_sent, asks) = mpsc::channel(ASKS);
    let (harness, names, mode) = if no_tools {
        (harness, Vec::new(), None)
    } else {
        let approver = Arc::new(approver::TerminalApprover::new(asks_sent));
        let (harness, names, mode) = with_tools(harness, tools, approver, servers)?;
        (harness, names, Some(mode))
    };
    let harness = Harness::new(harness).map_err(Failure::Config)?;
    Ok((harness, store, names, asks, mode))
}

/// `harness` with the built-in tools and then the MCP servers' (in the order of the servers' names), whose approvals
/// `approver` answers (the chat's asks the person through the terminal, `tongs run`'s has nobody to ask), the tools' names
/// (the list every session is made with), and the seat of the permission mode that every session's gate reads, with the
/// config's rules judging first.
pub(crate) fn with_tools(
    harness: HarnessConfig,
    tools: Tools,
    approver: Arc<dyn Approver>,
    servers: &Servers,
) -> Result<(HarnessConfig, Vec<String>, Arc<ModeSeat>), Failure> {
    let Tools {
        shell,
        checks,
        page,
        stop_checks,
        all,
        rules,
        protected,
        memory,
        outbox,
        todo,
        skills,
        home,
    } = tools;
    let mut registry =
        Toolbox::builtin_registry_with(SchemaSubset::BLOOMERY, &checks).map_err(Failure::Tools)?;
    // The memory tools follow the built-in ones, so that the header's tool order is the same with memory off and on up to
    // their place, and precede the servers' tools.
    if let Some(book) = &memory {
        let remember = RememberTool::new(Arc::clone(book)).map_err(Failure::Tools)?;
        let forget = ForgetTool::new(Arc::clone(book)).map_err(Failure::Tools)?;
        registry
            .register(Arc::new(remember))
            .map_err(Failure::Tools)?;
        registry
            .register(Arc::new(forget))
            .map_err(Failure::Tools)?;
    }
    // `tell` follows the memory tools for the same reason: the header's tool order is the same without it up to its place.
    if let Some(outbox) = &outbox {
        let tell = TellTool::new(Arc::clone(outbox)).map_err(Failure::Tools)?;
        registry.register(Arc::new(tell)).map_err(Failure::Tools)?;
    }
    // `todo` follows `tell` for the same reason: with the file's `todo` off, the header's tool order is the one before it
    // existed, and the tool's definition is not in the request at all.
    match todo {
        TodoListing::On => {
            let tool = TodoTool::new().map_err(Failure::Tools)?;
            registry.register(Arc::new(tool)).map_err(Failure::Tools)?;
        }
        TodoListing::Off => {}
    }
    // `skill` is registered only when at least one skill is listed: zero skills leaves the tool list byte-identical.
    if let Some(catalog) = &skills
        && catalog.has_listed()
    {
        let skill = SkillTool::new(Arc::clone(catalog)).map_err(Failure::Tools)?;
        registry.register(Arc::new(skill)).map_err(Failure::Tools)?;
    }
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
    let seat = Arc::new(ModeSeat::new(all));
    let toolset = Toolset::new(registry, approver, Arc::new(LocalExecutor::default()))
        .shell(shell)
        .page(page)
        .stop_checks(stop_checks)
        .mode(Arc::clone(&seat))
        .rules(rules)
        .protected(protected);
    let toolset = match home {
        Some(home) => toolset.home(home),
        None => toolset,
    };
    Ok((harness.tools(toolset), names, seat))
}

/// What the chat starts MCP servers from: a flag that turns them off, or the servers the config file lists, the
/// variables they get beside their own and the folder they start in.
pub(crate) enum Mcp {
    /// A flag says none is started: nothing is read or started, and nothing is said of the servers beyond the flag.
    Off(Off),
    /// The file's servers (possibly none).
    Listed {
        servers: Vec<McpServer>,
        /// The allow-list the `shell` tool gets.
        env: ShellEnv,
        /// The folder the chat works in, which every server starts in.
        cwd: PathBuf,
        /// The config file in force, which the servers were read from and a row about one that did not start names.
        file: Option<PathBuf>,
    },
}

impl Mcp {
    /// What the flags and the config file say of the servers: `--no-mcp` turns them off first, since it names itself;
    /// `--no-tools` lists no tool at all, so no server's either; else the file's are listed, to start in `work`.
    fn of(mcp: McpUse, no_tools: bool, settings: &Resolved, env: ShellEnv, work: &Path) -> Self {
        if mcp == McpUse::Off {
            Self::Off(Off::NoMcp)
        } else if no_tools {
            Self::Off(Off::NoTools)
        } else {
            Self::Listed {
                servers: settings.mcp_servers.clone(),
                env,
                cwd: work.to_path_buf(),
                file: settings.config_path.clone(),
            }
        }
    }

    /// Starts the servers with nothing written, for a command that has no terminal ([`started`] is the chat's, which says
    /// on its terminal which servers it is starting). The first SIGINT cancels the starts under way; any other signal ends
    /// the command ([`Servers::start_until`]).
    ///
    /// # Errors
    ///
    /// [`Failure::McpName`] for a listed name the MCP client refuses.
    pub(crate) async fn start_quietly(&self, signals: &mut Signals) -> Result<Started, Failure> {
        match self {
            Self::Off(why) => Ok(Started::Ready(Servers::off(*why))),
            Self::Listed {
                servers,
                env,
                cwd,
                file,
            } => Servers::start_until(servers, env, cwd, file.as_deref(), signals)
                .await
                .map_err(Failure::McpName),
        }
    }
}

/// What the chat's part that needs the runtime came to when no [`Failure`] stopped it.
enum Ran {
    /// A signal ended the chat before it opened a session (the engine's connect, the servers' start): its exit, and no
    /// session to name.
    Signalled(Exit),
    /// The chat opened a session, and its servers were ended.
    Chatted(Chatted),
}

/// One sitting of the chat: the session it opened with, the one open at the end, how its loop ended and how its last
/// history writes came to.
struct Sitting {
    first: SessionId,
    id: SessionId,
    /// The engine of the config file the chat moved to and ended on, when it moved.
    moved: Option<String>,
    exit: Result<Exit, ChatError>,
    /// How the history writes the loop had not read came to: said on `err` once the terminal is given back.
    history: runtime::Flushed,
}

/// A chat that ran: its sitting, how ending its MCP servers went, and whether the line that says the shutdown waits could
/// be written.
struct Chatted {
    sitting: Sitting,
    shutdown: Shutdown,
    said: io::Result<()>,
}

/// What a chat's exit is, once its servers are ended and what it writes on the way out is written (`left`: the first
/// failure of the line that says the shutdown waits and of the line that names the session). The rule, once:
///
/// - An error the chat ended with is reported as itself, whatever else happened since; it outranks everything below.
/// - A signal's exit outranks an output failure of leaving: a terminal that is gone (the usual reason for a SIGHUP)
///   cannot take the last lines, and the exit a parent reads is still the signal's. A signal that came while the
///   shutdown waited is the exit of a chat that ended well; a signal that ended the loop stays its exit.
/// - Otherwise a write that failed is the chat's output failure, and no failure is the loop's own exit.
///
/// # Errors
///
/// [`Failure::Chat`] when the chat ended with an error; [`Failure::Output`] when a write of leaving failed and no signal
/// ended the chat.
fn settled(
    exit: Result<Exit, ChatError>,
    shutdown: Shutdown,
    left: io::Result<()>,
) -> Result<Exit, Failure> {
    match (exit, shutdown, left) {
        (Err(error), Shutdown::Finished | Shutdown::Cut(_), _) => Err(Failure::Chat(error)),
        (Ok(_), Shutdown::Cut(signal), _) => Ok(signal),
        (Ok(exit), Shutdown::Finished, Ok(())) => Ok(exit),
        (Ok(exit), Shutdown::Finished, Err(_)) if exit.by_signal() => Ok(exit),
        (Ok(_), Shutdown::Finished, Err(error)) => Err(Failure::Output(error)),
    }
}

/// What the servers' start left: how it ended, and how erasing its line from the terminal went.
struct Up {
    started: Started,
    erased: io::Result<()>,
}

/// Starts the servers `mcp` names, all at the same time, before the terminal is taken. A server that cannot start is an
/// outcome the chat says by name in its transcript; it does not end the chat. One line naming the servers being started,
/// no wider than the terminal, is on the screen while they start and is erased when the start ends, so what stays on the
/// screen is the chat's own opening; the first Ctrl-C cancels the starts ([`Servers::start_until`]).
///
/// The erasing is not an error of this function: servers exist when it is written, so its failure is returned with them
/// ([`Up::erased`]), for the caller to end them first, and a signal that ended the start outranks it.
///
/// # Errors
///
/// [`Failure::McpName`] for a listed name the MCP client refuses; [`Failure::Output`] when the line that names the servers
/// cannot be written, before any exists.
async fn started(
    mcp: &Mcp,
    cols: u16,
    signals: &mut Signals,
    out: &mut dyn Write,
) -> Result<Up, Failure> {
    let (listed, env, cwd, file) = match mcp {
        Mcp::Off(why) => {
            return Ok(Up {
                started: Started::Ready(Servers::off(*why)),
                erased: Ok(()),
            });
        }
        Mcp::Listed {
            servers,
            env,
            cwd,
            file,
        } => (servers, env, cwd, file.as_deref()),
    };
    if listed.is_empty() {
        // Nothing to start, so nothing was said and nothing is erased.
        let started = Servers::start_until(listed, env, cwd, file, signals).await;
        return Ok(Up {
            started: started.map_err(Failure::McpName)?,
            erased: Ok(()),
        });
    }
    let names: Vec<&str> = listed.iter().map(|server| server.name.as_str()).collect();
    write!(out, "{}", mcp::starting_line(&names, cols))
        .and_then(|()| out.flush())
        .map_err(Failure::Output)?;
    let started = Servers::start_until(listed, env, cwd, file, signals).await;
    // Back to the line's start and the line cleared: the terminal is a terminal (the chat refused any other before this),
    // and the cursor is where the line left it, on the line.
    let erased = write!(out, "{}", mcp::STARTING_ERASED).and_then(|()| out.flush());
    // A listed name the client refuses started nothing, and is the config's fault: it outranks the terminal's.
    Ok(Up {
        started: started.map_err(Failure::McpName)?,
        erased,
    })
}

/// How ending the servers went, and how writing the line that says it waits went.
struct Ending {
    shutdown: Shutdown,
    said: io::Result<()>,
}

/// Ends the servers on the way out of the chat, gracefully, with the signals still listened for: a signal that comes while
/// it waits ends the wait at once. When a server did not exit when its input was closed, one line on the terminal the
/// chat gave back names the servers it is waiting for, no wider than the terminal ([`Servers::shutdown_until`] decides
/// that: the first step's grace ran out on them). The line is a courtesy: when the terminal cannot take it the failure is
/// returned in [`Ending::said`] for [`settled`] to weigh, and the second step (SIGTERM, then SIGKILL) runs all the same.
async fn ended(servers: &Servers, cols: u16, signals: &mut Signals, out: &mut dyn Write) -> Ending {
    let mut said: io::Result<()> = Ok(());
    let shutdown = servers
        .shutdown_until(signals, |waiting| {
            let names: Vec<&str> = waiting.iter().map(|name| name.as_str()).collect();
            said = writeln!(out, "{}", mcp::ending_line(&names, cols)).and_then(|()| out.flush());
        })
        .await;
    Ending { shutdown, said }
}

/// What the UI looks like on the terminal this process has: refused by name when standard input and output are not both
/// one, or when `TERM` names one that cannot move the cursor; else its size, the colours its environment allows, and
/// `theme` and the motion the person asked for. Nothing is written to the terminal and it is not taken.
fn look_of(
    env: Env<'_>,
    theme: Theme,
    scheme: Scheme,
    reduced_motion: bool,
    notify: Notify,
    keyboard_probe: KeyboardProbe,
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
        scheme,
        depth: terminal.depth(),
        motion: if reduced_motion {
            Motion::Reduced
        } else {
            Motion::Full
        },
        notify,
        keyboard_probe,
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
