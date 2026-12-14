//! Why `tongs run` or `tongs chat` did not finish, as one enum (R3): each variant knows the line a person reads and the exit code a
//! script reads. A failure of the core keeps its own text; the CLI adds only what the core cannot know, the flag or the
//! file the value came from.

use std::fmt;
use std::io;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use tongs_core::engine::EngineError;
use tongs_core::engine::openai::{ConnectError, OpenAiError, ServerState, SetupError};
use tongs_core::events::Refusal;
use tongs_core::facts::FactError;
use tongs_core::hooks::HookConfigError;
use tongs_core::ids::{IdsError, ParseIdError, SessionId};
use tongs_core::journal::JournalError;
use tongs_core::mcp::McpError;
use tongs_core::run::{ConfigError, RunError, SessionError};
use tongs_core::schema::SchemaError;
use tongs_core::store::StoreError;
use tongs_core::tools::{FrozenGlobError, ToolError, Unavailable};
use tongs_core::units::Bytes;
use tongs_core::workfolder::WorkFolderError;

use crate::app::{input, project};
use crate::args::ArgError;
use crate::chat::{ChatError, Unplaced};
use crate::config::{self, Address, ENDPOINT_VAR, Origin, Pick, Resolved};
use crate::exit::Exit;
use crate::launch::LaunchError;
use crate::mail;
use crate::memory;
use crate::player::PlayError;
use crate::printed::{Shell, argument, inert};
use crate::script::{Place, ScriptError};
use crate::state_dir::NoStateDir;
use crate::system;

/// Why the key named by `--key-env` cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyError {
    /// The variable is unset or empty; `origin` is what named it.
    Unset { name: String, origin: Origin },
    /// The value is not valid UTF-8.
    NotUnicode { name: String },
    /// The value cannot be a bearer token.
    Unusable { name: String, why: &'static str },
}

impl fmt::Display for KeyError {
    /// `<name>: <what> — <next step>`; the key itself is never written.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unset { name, origin } => write!(
                f,
                "key_env_unset: ${name} is unset or empty — export it (export {name}=KEY), or {}",
                match origin {
                    Origin::File(at) => format!("remove `{}` from {}", at.key, at.path.display()),
                    Origin::Flag | Origin::Env(_) => "leave out --key-env".to_owned(),
                }
            ),
            Self::NotUnicode { name } => write!(
                f,
                "bad_key: the value of ${name} is not valid UTF-8 — a bearer key is plain ASCII"
            ),
            Self::Unusable { name, why } => write!(
                f,
                "bad_key: the value of ${name} is not usable: {why} — put the key alone in the variable, without a `Bearer ` prefix"
            ),
        }
    }
}

impl std::error::Error for KeyError {}

/// Why the command did not finish.
#[derive(Debug)]
pub(crate) enum Failure {
    /// The command line was not accepted.
    Args(ArgError),
    /// The config file cannot be found, read or used, or the settings cannot be made from it.
    ConfigFile(config::Error),
    /// No state directory could be named.
    StateDir(NoStateDir),
    /// The script file cannot be read.
    ScriptRead { path: PathBuf, error: io::Error },
    /// The script file is not UTF-8; `valid_up_to` is the offset of the first bad byte.
    ScriptNotUtf8 { path: PathBuf, valid_up_to: usize },
    /// The script has an error.
    Script { path: PathBuf, error: ScriptError },
    /// The reuse fact is not a reuse model; `origin` is the flag or config key it came from.
    Reuse { error: FactError, origin: Origin },
    /// The key named by `--key-env` cannot be used.
    Key(KeyError),
    /// The endpoint is not a usable URL; `origin` is the flag, variable or config key it came from.
    Endpoint { error: SetupError, origin: Origin },
    /// The server could not be attached to; `from` is where its address came from, which the refusal names so the person
    /// knows which place to change (none when no address is set, and then nothing connects).
    Connect {
        error: ConnectError,
        /// Boxed: a failure is returned by most functions of the crate, and the address would make every one larger.
        from: Option<Box<Address>>,
    },
    /// The id seat could not start.
    Ids(IdsError),
    /// The environment could not be taken in: the process could not start itself again with a small one, or receive
    /// what the first start handed over (`launch`). Boxed: it holds a path and the system's error.
    Launch(Box<LaunchError>),
    /// The harness refused its configuration.
    Config(ConfigError),
    /// The session could not be made.
    Session(SessionError),
    /// A new session could not be made by the chat or by `tongs run PROMPT` because its header would be longer than a store
    /// reads ([`JournalError::HeaderTooLarge`]): the tools are in it, so the MCP servers are a way out the text names, as
    /// `tongs run -p`, which lists no tool, does not have.
    SessionTooLarge(SessionError),
    /// The standard input or the text of `--prompt` makes no prompt to run.
    Prompt(input::Error),
    /// The project's instruction file is there and cannot be used.
    ProjectFile(project::Error),
    /// A file the `system` setting names is not there or cannot be used.
    SystemFile(system::FileError),
    /// The script, or the prompt, stopped before its last run ended, or the prompt's run did not end in a whole answer.
    Play(Box<PlayError>),
    /// The output cannot be written.
    Output(io::Error),
    /// The async runtime could not start.
    Runtime(io::Error),
    /// `tongs chat` was given no endpoint, by flag, variable or engine.
    NoEndpoint,
    /// The theme (`--theme`, or the config file's) names no theme.
    Theme { given: String, origin: Origin },
    /// `--sandbox` names no level of the sandbox (the config file's key is checked when the file is read).
    Sandbox { given: String, origin: Origin },
    /// The temp folder of the session's sandbox cannot be made: the commands would have nowhere to write but the work
    /// folder, and a chat does not start quietly with less than it promised.
    SandboxTemp { error: io::Error, base: PathBuf },
    /// `tongs run`: `work-folder` was asked for by name (the config file's `sandbox`, or `--sandbox` of a run with a
    /// prompt) and this machine cannot enforce it. Nothing may run unconfined on a level asked for by name, so the run
    /// ends before its first model turn.
    SandboxRun(Unavailable),
    /// `--session` is not a session id.
    SessionId(ParseIdError),
    /// The current directory, the default work folder, cannot be read; `asker` is the command that needed it, which says
    /// what that command can do instead.
    CurrentDir { error: io::Error, asker: Asker },
    /// The work folder cannot be granted; `asker` is the command that needed it, which says what it can do instead.
    Work {
        error: WorkFolderError,
        asker: Asker,
    },
    /// A place the tools are kept out of (the config file, the state directory) might lie inside the work folder and
    /// cannot be placed there, so the chat cannot promise to ask before a write to it.
    Protect(WorkFolderError),
    /// A frozen glob (the config file's `permissions.frozen` or `--freeze`) does not parse where the session is made,
    /// after it was taken in; the config file's and the flag's are each refused by name where they are read, so this is
    /// the core's refusal of a pattern that passed both.
    FrozenGlob(FrozenGlobError),
    /// `--output-schema FILE` could not be read from disk before the run started.
    OutputSchemaRead { path: PathBuf, error: io::Error },
    /// `--output-schema FILE` was not a valid JSON Schema document (or exceeded the size bound).
    OutputSchema { path: PathBuf, error: SchemaError },
    /// The notes files cannot be used by `tongs memory`: a file that cannot be read or made, or an editor that cannot run.
    Memory(memory::Failed),
    /// The inbox or the outbox cannot be used, or `tongs send` cannot write its line.
    Mail(mail::Failed),
    /// The built-in tools could not be made.
    Tools(ToolError),
    /// Configured lifecycle hooks failed validation when building the runner.
    Hooks(HookConfigError),
    /// A server of the config file has a name the core's MCP client refuses: the file's rule and the client's are the
    /// same rule, so this is a disagreement between them.
    McpName(McpError),
    /// The session `--session` names could not be opened.
    Open(SessionError),
    /// The state directory's sessions could not be listed.
    List(StoreError),
    /// `tongs doctor --save` could not read the engine's stored facts or write the new ones.
    Facts(StoreError),
    /// `--continue` found no session of this folder to go on from: `elsewhere` sessions with turns were started in
    /// other folders, `unrecorded` have a journal that records no folder, `unreadable` journals could not be read, and
    /// no other holds a turn.
    NoSessionToContinue {
        elsewhere: usize,
        unrecorded: usize,
        unreadable: usize,
    },
    /// `--session` names a session started in another folder, and `--here` was not given.
    OtherFolder {
        session: SessionId,
        recorded: String,
        here: String,
    },
    /// `--session` or `-c` names a session started with other folders beside the work folder than this start grants
    /// (`--add-dir`), or with ones that cannot be granted now.
    OtherRoots {
        session: SessionId,
        recorded: String,
        given: String,
    },
    /// A folder `--add-dir` or the config file's `add_dirs` names cannot be granted beside the work folder.
    AddDir(WorkFolderError),
    /// A session's effort and the engine's declaration disagree (`name` is the refusal's, `why` what to do): the ask is in
    /// the session's first header and the session started without it, or the session's last request asked for what this
    /// engine is not declared to take.
    SessionEffort { name: &'static str, why: String },
    /// `--session` names a session whose journal records no folder (it is older than the record), and `--here` was not
    /// given.
    FolderNotRecorded { session: SessionId, here: String },
    /// `--session` names a session whose journal's first line is longer than a store reads (`bound`), so its folder is
    /// not known, and `--here` was not given.
    FirstLineTooLong { session: SessionId, bound: Bytes },
    /// `--session` or `-c` names a session whose last `engine` entry cannot be found again by this start, and the command
    /// line named no engine: `tongs run PROMPT` refuses it, where the chat says it in a row and goes on.
    SessionEngine(Unplaced),
    /// Standard input or output is not a terminal.
    NotATerminal,
    /// `TERM` is unset, empty or `dumb`: the terminal cannot move the cursor the live region is drawn with. `term` is
    /// what `TERM` held, `None` when it is not set.
    DumbTerminal { term: Option<String> },
    /// The chat failed after it took the terminal.
    Chat(ChatError),
    /// `tongs run PROMPT` was still going when `--timeout` (`seconds`) ran out, and stopped.
    TimedOut { seconds: NonZeroU64 },
    /// `tongs run PROMPT` was still waiting for a server that is loading its model when `--timeout` (`seconds`) ran out:
    /// no request was sent and no session was made.
    LoadingTimedOut {
        /// The server's address.
        endpoint: String,
        /// `--timeout`.
        seconds: NonZeroU64,
    },
}

/// The command that needed the current directory, so that a refusal offers what that command can do: not every one has
/// a `--work`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asker {
    /// `tongs chat`, `tongs run PROMPT`: `--work DIR` names another folder.
    Chat,
    /// `tongs run -p`: `--no-project-file` leaves the folder's project file unread.
    Prompt,
    /// `tongs config`: it reports on the folder it is run in, and nothing names another.
    Config,
}

impl Asker {
    /// What the person can do about a current directory that cannot be read.
    const fn way_out(self) -> &'static str {
        match self {
            Self::Chat => "cd into a folder, or pass --work DIR",
            Self::Prompt => {
                "cd into a folder, or pass --no-project-file to run without reading its project file"
            }
            Self::Config => "cd into a folder",
        }
    }
}

/// `no_session_to_continue`: the state directory holds no session of this folder to go on from. The sessions that exist
/// but are not this folder's are counted by kind (`elsewhere` started in other folders, `unrecorded` with no folder in
/// their journal) and so are the journals that could not be read, each only when there are some, one line in all.
fn nothing_to_continue(
    f: &mut fmt::Formatter<'_>,
    elsewhere: usize,
    unrecorded: usize,
    unreadable: usize,
) -> fmt::Result {
    let folders = elsewhere > 0 || unrecorded > 0;
    f.write_str(if folders {
        "no_session_to_continue: the state directory holds no session of this folder to continue"
    } else {
        "no_session_to_continue: the state directory holds no session to continue"
    })?;
    if folders {
        let mut parts = Vec::new();
        if elsewhere > 0 {
            let verb = if elsewhere == 1 {
                "belongs to another folder"
            } else {
                "belong to other folders"
            };
            parts.push(format!("{} {verb}", counted(elsewhere, "session")));
        }
        if unrecorded > 0 {
            let who = if unrecorded == 1 {
                "one session has".to_owned()
            } else {
                format!("{unrecorded} sessions have")
            };
            parts.push(format!("{who} no recorded folder"));
        }
        write!(
            f,
            " ({}; `tongs sessions` says where each is, and `tongs chat --session ID --here` opens one here)",
            parts.join("; ")
        )?;
    }
    if unreadable > 0 {
        write!(
            f,
            " ({} could not be read; `tongs sessions` says why)",
            counted(unreadable, "journal")
        )?;
    }
    f.write_str(" — start one with `tongs chat`, and `tongs chat --continue` goes on from it")
}

/// `count` and its `noun` as a person reads them: `one journal`, `2 journals`.
fn counted(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("one {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// A work folder refusal as the command `asker` says it. Only the chat has `--work`: its refusal names the flag before
/// the folder. A command that works in the current directory has none, so its refusal keeps what happened and ends with
/// what that command can do instead of the core's advice to grant a folder by its path (the core's next step is what
/// follows the last ` — `: a folder named with one in it is before it, and no next step holds one).
fn work_refusal(error: &WorkFolderError, asker: Asker) -> String {
    let text = error.to_string();
    match asker {
        Asker::Chat => with_flag(&text, "--work"),
        Asker::Prompt | Asker::Config => {
            let what = text
                .rsplit_once(" — ")
                .map_or(text.as_str(), |(what, _)| what);
            format!("{what} — {}", asker.way_out())
        }
    }
}

/// The `protected_path` refusal: a place tongs keeps the tools out of cannot be placed in the work folder. The core's text
/// can hold a path, so it is written inert.
fn protect_refusal(error: &WorkFolderError) -> String {
    format!(
        "protected_path: the config file or the state directory cannot be placed in the work folder, so tongs cannot ask before a tool writes to it: {} — name them with --config and --state-dir by a plain path, or start the chat with --work on a folder that does not hold them",
        inert(&error.to_string())
    )
}

/// `text`, a refusal `<name>: <rest>`, with `flag ` put before `rest`: the core's errors name the value, not the flag.
fn with_flag(text: &str, flag: &str) -> String {
    match text.split_once(": ") {
        Some((name, rest)) => format!("{name}: {flag} {rest}"),
        None => format!("{flag}: {text}"),
    }
}

/// `text`, a core refusal `<name>: <rest>`, with the place its value came from put before `rest` and, for a value from
/// the config file, the file named at the end.
fn attributed(text: &str, origin: &Origin, flag: &str) -> String {
    match origin {
        Origin::Flag => with_flag(text, flag),
        Origin::Env(var) => with_flag(text, &format!("${}", var.name())),
        Origin::File(at) => {
            format!("{} (in {})", with_flag(text, &at.key), at.path.display())
        }
    }
}

/// A refusal of the connect, and where the address it tried came from when the refusal is about the address: nothing
/// answered there, or what answered was not the server's base (no model list route, or no list in what it sent). A
/// refusal of a server that answered and refused the person (a key, a limit, a fault of its own) says nothing of it.
fn connect_text(
    error: &ConnectError,
    from: Option<&Address>,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    fmt::Display::fmt(error, f)?;
    match (error, from) {
        (ConnectError::Unreachable { .. } | ConnectError::TimedOut { .. }, Some(from)) => {
            write!(f, ". {}", address_sentence(from, Heard::Nothing))
        }
        (
            ConnectError::Refused { status: 404, .. } | ConnectError::NotOpenAi { .. },
            Some(from),
        ) => write!(f, ". {}", address_sentence(from, Heard::Another)),
        (
            ConnectError::Refused { .. }
            | ConnectError::Named { .. }
            | ConnectError::Setup(_)
            | ConnectError::Identity(_),
            _,
        )
        | (
            ConnectError::Unreachable { .. }
            | ConnectError::TimedOut { .. }
            | ConnectError::NotOpenAi { .. },
            None,
        ) => Ok(()),
    }
}

/// What came back from the address, which decides the step: nothing did (start the server), or something that is not the
/// server's base did (the address is wrong).
#[derive(Clone, Copy)]
enum Heard {
    Nothing,
    Another,
}

/// Where the address came from and what to do about it, as one sentence.
fn address_sentence(from: &Address, heard: Heard) -> String {
    match from {
        Address::Flag => match heard {
            Heard::Nothing => {
                "The address was given with --endpoint: start a server there, or fix the address"
            }
            Heard::Another => {
                "The address was given with --endpoint: fix it if it is not the server's base"
            }
        }
        .to_owned(),
        Address::Env(var) => {
            let name = var.name();
            match heard {
                Heard::Nothing => format!(
                    "The address is the value of ${name}: start a server there, or change or unset the variable"
                ),
                Heard::Another => format!(
                    "The address is the value of ${name}: change or unset the variable if it is not the server's base"
                ),
            }
        }
        Address::Engine { name, pick, file } => {
            let file = file.display();
            match (pick, heard) {
                (Pick::Default, Heard::Nothing) => format!(
                    "The address is the `endpoint` of engine `{name}` in {file}, the file's default: start the server there, or choose another engine with --engine NAME or an address with --endpoint URL"
                ),
                (Pick::Default, Heard::Another) => format!(
                    "The address is the `endpoint` of engine `{name}` in {file}, the file's default: fix it there if it is not the server's base, or choose another engine with --engine NAME or an address with --endpoint URL"
                ),
                (Pick::Flag, Heard::Nothing) => format!(
                    "The address is the `endpoint` of engine `{name}` in {file}, named with --engine: start the server there, or change its `endpoint` in the file"
                ),
                (Pick::Flag, Heard::Another) => format!(
                    "The address is the `endpoint` of engine `{name}` in {file}, named with --engine: change its `endpoint` in the file if it is not the server's base"
                ),
            }
        }
    }
}

/// The exit code for an HTTP status the server refused with.
const fn of_status(status: u16) -> Exit {
    match status {
        401 | 403 => Exit::NoPermission,
        408 | 425 | 429 | 500..=599 => Exit::TryAgain,
        _ => Exit::Unavailable,
    }
}

fn of_setup(error: &SetupError) -> Exit {
    match error {
        SetupError::Endpoint { .. } | SetupError::Route { .. } => Exit::Usage,
        SetupError::Token { .. } | SetupError::Tls { .. } => Exit::Config,
    }
}

fn of_engine(error: &EngineError) -> Exit {
    match error {
        EngineError::Connect { .. } => Exit::Unavailable,
        EngineError::Http { status, .. } => of_status(*status),
        EngineError::StreamError { .. }
        | EngineError::StreamCut { .. }
        | EngineError::StreamStalled { .. }
        | EngineError::FirstTokenTimeout { .. }
        | EngineError::Cancelled { .. } => Exit::TryAgain,
        EngineError::Malformed { .. } => Exit::Protocol,
    }
}

/// The exit of a request `tongs doctor` sent that failed.
pub(crate) fn of_probe(error: &OpenAiError) -> Exit {
    match error {
        OpenAiError::Connect { .. } => Exit::Unavailable,
        OpenAiError::Http { status, .. } => of_status(*status),
        OpenAiError::StreamError { .. }
        | OpenAiError::StreamCut { .. }
        | OpenAiError::FirstTokenTimeout { .. } => Exit::TryAgain,
        OpenAiError::Malformed { .. } => Exit::Protocol,
    }
}

fn of_run(error: &RunError) -> Exit {
    match error {
        RunError::Engine(error) | RunError::EngineWithImages { error, .. } => of_engine(error),
        // The server limited its clients or failed for now, and the retries a run makes did not get past it: it may be
        // back soon, so the same command run again may work (a server that never answered is `connect`, 69, at once).
        RunError::RateLimited { .. } | RunError::EngineUnavailable { .. } => Exit::TryAgain,
        // The chat, and `tongs run PROMPT`, put a session on their engine before a request, and a journal that cannot say
        // so is the journal's failure; `tongs run -p` and `--script` never do it.
        RunError::Journal(_) | RunError::EngineNotRecorded { .. } => Exit::CantCreate,
        // A notes file the person can mend (`tongs memory --edit`) or skip (`--no-memory`), or an inbox file that was
        // replaced or cut or cannot be read: a setting that does not fit what they started.
        RunError::Memory(_) | RunError::Inbox(_) => Exit::Config,
        RunError::NothingToResume { .. }
        | RunError::ContextFull { .. }
        | RunError::ImagesNeedSight { .. }
        | RunError::ImageRefused { .. } => Exit::BadScript,
        RunError::Unreadable { .. } => Exit::Protocol,
        RunError::PromptBlocked { .. } => Exit::Refused,
        // `tongs run` has no approver, and a name the run writes breaking its rule is a build defect (the core's own
        // words): none is the user's to fix. A compaction's refusal does not reach here either: a run's own compaction
        // that fails is a `compaction_stopped` event and the run goes on, and the one after a whole answer is the
        // result's `compaction` field.
        RunError::Busy { .. }
        | RunError::ApprovalTransport { .. }
        | RunError::Name(_)
        | RunError::NothingToCompact { .. }
        | RunError::LastTurnAlone { .. }
        | RunError::SummaryFailed { .. }
        | RunError::SummaryTooLong { .. }
        | RunError::SummaryCalled { .. }
        | RunError::SummaryEmpty
        | RunError::SummaryShort { .. }
        | RunError::SummaryCut => Exit::Internal,
    }
}

fn of_connect(error: &ConnectError) -> Exit {
    match error {
        ConnectError::Setup(error) => of_setup(error),
        ConnectError::Unreachable { .. } | ConnectError::NotOpenAi { .. } => Exit::Unavailable,
        ConnectError::Refused { status, .. } => of_status(*status),
        // A server loading its model or busy is well again soon; one that refuses the key is not.
        ConnectError::Named { state, .. } => match state {
            ServerState::Loading | ServerState::Busy { .. } => Exit::TryAgain,
            ServerState::Unauthorized => Exit::NoPermission,
        },
        ConnectError::TimedOut { .. } => Exit::TryAgain,
        ConnectError::Identity(_) => Exit::Config,
    }
}

impl Failure {
    /// A refusal of the connect, with where the address it tried came from (`settings` gave it).
    pub(crate) fn connect(error: ConnectError, settings: &Resolved) -> Self {
        Self::Connect {
            error,
            from: settings.address().map(Box::new),
        }
    }

    /// The exit code of this failure.
    pub(crate) fn exit(&self) -> Exit {
        match self {
            Self::Args(_)
            | Self::Reuse { .. }
            | Self::NoEndpoint
            | Self::Theme { .. }
            | Self::Sandbox { .. }
            | Self::SessionId(_)
            | Self::Work { .. }
            | Self::Protect(_)
            | Self::FrozenGlob(_)
            | Self::NoSessionToContinue { .. }
            | Self::OtherFolder { .. }
            | Self::OtherRoots { .. }
            | Self::AddDir(_)
            | Self::SessionEffort { .. }
            | Self::FolderNotRecorded { .. }
            | Self::FirstLineTooLong { .. } => Exit::Usage,
            Self::StateDir(_)
            | Self::Key(_)
            | Self::SandboxTemp { .. }
            | Self::SandboxRun(_)
            | Self::CurrentDir { .. }
            | Self::SessionEngine(_)
            | Self::NotATerminal
            | Self::Memory(_)
            | Self::OutputSchemaRead { .. }
            | Self::OutputSchema { .. }
            | Self::Hooks(_)
            // The inbox the person named cannot be read at its end, or a request field failed wire validation.
            | Self::Session(SessionError::Inbox(_) | SessionError::Wire(_))
            | Self::DumbTerminal { .. } => Exit::Config,
            Self::ScriptRead { .. } => Exit::NoScript,
            // A step that names a place the tree lacks cannot run where it stands, as `NothingToResume` cannot;
            // `tongs run` has no branch or switch step, so none comes today.
            Self::ScriptNotUtf8 { .. }
            | Self::Script { .. }
            | Self::Session(
                SessionError::NotABranchPoint { .. }
                | SessionError::UnknownEntry { .. }
                | SessionError::UnknownHead { .. }
                | SessionError::HeadExists { .. },
            ) => Exit::BadScript,
            Self::Mail(error) => error.exit(),
            Self::ConfigFile(error) => error.exit(),
            Self::Prompt(error) => error.exit(),
            Self::ProjectFile(error) => error.exit(),
            Self::SystemFile(error) => error.exit(),
            Self::Endpoint { error, .. } => of_setup(error),
            Self::Connect { error, .. } => of_connect(error),
            // The spec `tongs run -p` builds lists no tools, so a tool list that cannot be made is a defect in tongs, and so
            // is a built-in tool whose spec stopped passing its checks; it runs one run on a session it just made, so
            // a busy one is the same; and it records no facts, so a missing fact store is too.
            Self::Launch(error) => match &**error {
                LaunchError::TooLarge { .. } | LaunchError::Marker { .. } => Exit::Config,
                LaunchError::Exec { .. }
                | LaunchError::Handover { .. }
                | LaunchError::Receive { .. }
                | LaunchError::Handoff(_)
                | LaunchError::Hardening(_) => Exit::Internal,
            },
            Self::Ids(_)
            | Self::Config(_)
            | Self::Runtime(_)
            | Self::Tools(_)
            | Self::McpName(_)
            | Self::Session(
                SessionError::Locked { .. }
                | SessionError::HeldHere { .. }
                | SessionError::UnknownEngine { .. }
                | SessionError::Tools(_)
                | SessionError::Todo(_)
                | SessionError::Busy { .. }
                | SessionError::NoFactStore,
            ) => Exit::Internal,
            Self::Session(SessionError::Journal(_))
            | Self::SessionTooLarge(_)
            | Self::List(_)
            | Self::Facts(_) => Exit::CantCreate,
            Self::Play(error) => match &**error {
                PlayError::Run { error, .. } => of_run(error),
                PlayError::Output(_) => Exit::Output,
                PlayError::CancelNotReached { .. } => Exit::BadScript,
                PlayError::Incomplete(why) => why.exit(),
                PlayError::Lagged { .. } | PlayError::Task(_) | PlayError::RunVanished { .. } => {
                    Exit::Internal
                }
            },
            Self::Output(_) => Exit::Output,
            Self::Open(error) => of_open(error),
            Self::Chat(error) => error.exit(),
            Self::TimedOut { .. } | Self::LoadingTimedOut { .. } => Exit::TimedOut,
        }
    }
}

/// A script's own refusal: its name, the file, the line when it has one, what is wrong and the next step.
fn script_refusal(f: &mut fmt::Formatter<'_>, path: &Path, error: &ScriptError) -> fmt::Result {
    write!(f, "{}: {}", error.name(), path.display())?;
    if let Some(line) = error.line() {
        write!(f, " line {line}")?;
    }
    write!(f, ": {} — {}", error.what(), error.next_step())
}

/// The `internal` refusal for a server name the config file's rule passed and the MCP client's refused.
fn mcp_name(f: &mut fmt::Formatter<'_>, error: &McpError) -> fmt::Result {
    write!(
        f,
        "internal: {error} — the config file's rule for a server's name and the MCP client's disagree; report this as a tongs defect"
    )
}

/// The exit code of a session `--session` names that could not be opened.
const fn of_open(error: &SessionError) -> Exit {
    match error {
        SessionError::Locked { .. } | SessionError::HeldHere { .. } => Exit::TryAgain,
        SessionError::Journal(JournalError::Store(StoreError::NotFound { .. })) => Exit::Usage,
        SessionError::Journal(_) => Exit::CantCreate,
        // The inbox the person named cannot be read at its end, or a request field failed wire validation.
        SessionError::Inbox(_) | SessionError::Wire(_) => Exit::Config,
        // Opening runs nothing, branches nothing and records no facts, so these are defects in tongs.
        SessionError::UnknownEngine { .. }
        | SessionError::Tools(_)
        | SessionError::Todo(_)
        | SessionError::NoFactStore
        | SessionError::Busy { .. }
        | SessionError::NotABranchPoint { .. }
        | SessionError::UnknownEntry { .. }
        | SessionError::UnknownHead { .. }
        | SessionError::HeadExists { .. } => Exit::Internal,
    }
}

/// `session_engine_unavailable`: the session `tongs run PROMPT` was told to continue last ran on an engine this start
/// cannot find again, and no flag says where to send it instead. Nothing was sent, and the journal is as it was; the
/// chat draws the same fact as a row and goes on with the engine its start chose, which a run does not do for a caller
/// that cannot read the row.
fn session_engine(f: &mut fmt::Formatter<'_>, unplaced: &Unplaced) -> fmt::Result {
    write!(
        f,
        "session_engine_unavailable: {} — the prompt was not sent; name the engine with --engine NAME or --endpoint URL to continue the session there, or leave out --session and -c to start a new one",
        inert(&unplaced.what())
    )
}

/// The `session_in_another_folder` refusal. A folder is any text: written inert in the sentence, and as one word of the
/// command it names.
fn other_folder(
    f: &mut fmt::Formatter<'_>,
    session: SessionId,
    recorded: &str,
    here: &str,
) -> fmt::Result {
    let work = argument(recorded, Shell::HOST);
    let (recorded, here) = (inert(recorded), inert(here));
    write!(
        f,
        "session_in_another_folder: session {session} was started in {recorded}, not in {here} — run it from {recorded} (or pass --work {work}), or pass --here to open it in {here} on purpose"
    )
}

/// The `dumb_terminal` refusal: what `TERM` held, and the way that works.
fn dumb_terminal(f: &mut fmt::Formatter<'_>, term: Option<&str>) -> fmt::Result {
    let named = match term {
        None => "TERM is not set".to_owned(),
        Some("") => "TERM is empty".to_owned(),
        Some(name) => format!("TERM={name}"),
    };
    write!(
        f,
        "dumb_terminal: tongs chat draws a live region by moving the cursor, and this terminal cannot ({named}) — run it in a terminal that sets TERM to its name, or, if the terminal can move the cursor, start it as `TERM=xterm-256color tongs chat`; or use `tongs run -p \"...\"` for one answer on standard output"
    )
}

/// The refusal of a session whose first line is longer than a store reads, so its folder cannot be told.
fn first_line_too_long(
    f: &mut fmt::Formatter<'_>,
    session: SessionId,
    bound: Bytes,
) -> fmt::Result {
    write!(
        f,
        "session_first_line_too_long: the first line of session {session}'s journal is longer than {bound}, so its folder cannot be read and it is not known to belong here — pass --here to open it in this folder on purpose (the whole journal is read, and refused by name if it is not one), or read the file itself, or remove the session"
    )
}

fn output_failed(error: &io::Error) -> String {
    format!(
        "output_failed: cannot write the output: {error} — check that the pipe or file is still open"
    )
}

/// A setting that takes one of a few words (`--theme`, `--sandbox`): what a refusal of its word says. From the file the
/// refusal names the key and the file, from the flag the flag and the word given.
struct Words {
    /// The refusal's name.
    name: &'static str,
    /// The flag that sets it.
    flag: &'static str,
    /// What the word was to name, with its article.
    noun: &'static str,
    /// The words that are allowed.
    values: &'static str,
}

/// `--theme` and the file's `theme`.
const THEME: Words = Words {
    name: "bad_theme",
    flag: "--theme",
    noun: "a theme",
    values: "dark, light, forge, tokyo-night, catppuccin, rose-pine or mono (with optional -dark or -light)",
};

/// `--sandbox` and the file's `sandbox`.
const SANDBOX: Words = Words {
    name: "bad_sandbox",
    flag: "--sandbox",
    noun: "a sandbox level",
    values: "work-folder or off",
};

impl Words {
    /// `<name>: <where the word came from> is not <noun> — use <values>`.
    fn refusal(&self, given: &str, origin: &Origin) -> String {
        let Self {
            name,
            flag,
            noun,
            values,
        } = self;
        match origin {
            Origin::File(at) => format!(
                "{name}: `{}` of {} is not {noun} — use {values}",
                at.key,
                at.path.display()
            ),
            Origin::Flag | Origin::Env(_) => {
                format!("{name}: {flag} {given} is not {noun} — use {values}")
            }
        }
    }
}

/// `sandbox_temp_failed`: the folder the session's temp folder was to be made in, and the two ways out.
fn sandbox_temp_failed(error: &io::Error, base: &Path) -> String {
    format!(
        "sandbox_temp_failed: cannot make the session's temp folder in {}: {error} — set TMPDIR to a folder you can write, or start with --sandbox off",
        base.display()
    )
}

/// The text of [`Failure::TimedOut`].
fn timed_out(f: &mut fmt::Formatter<'_>, seconds: NonZeroU64) -> fmt::Result {
    write!(
        f,
        "timed_out: the run was still going after --timeout {seconds} s, so it was stopped, and so was the tool it had running — the session is saved up to there: raise --timeout, or `tongs run -c PROMPT` goes on from it"
    )
}

/// ` (script FILE, line N)` after the failure of a script's run, which has many places; nothing after the failure of a
/// prompt's, which has one: `(the prompt)` there read as a placeholder that leaked into the message.
fn where_it_ran(at: &Place) -> String {
    match at {
        Place::Line(line) => format!(" ({line})"),
        Place::Prompt => String::new(),
    }
}

/// The text of [`Failure::Play`]: the run that ended badly, or the output that could not be written.
fn play_failed(f: &mut fmt::Formatter<'_>, error: &PlayError) -> fmt::Result {
    match error {
        PlayError::Run {
            at,
            error:
                RunError::Engine(EngineError::Http {
                    status: status @ (401 | 403),
                    error,
                    ..
                }),
        } => write!(
            f,
            "http_{status}: the server refused the key: {}{} — set the variable that holds the key and pass its name with --key-env NAME",
            inert(&error.message),
            where_it_ran(at)
        ),
        // A stream that ended before the answer was whole, in a run of a prompt: the core's next step names `resume_run`
        // and a script's `resume` line, which a person at the command line has neither of. The session is saved up to
        // there, and the commands that go on from it are `timed_out`'s.
        PlayError::Run {
            at: Place::Prompt,
            error:
                RunError::Engine(
                    error @ (EngineError::StreamError { .. }
                    | EngineError::StreamCut { .. }
                    | EngineError::StreamStalled { .. }
                    | EngineError::FirstTokenTimeout { .. }),
                ),
        } => {
            let refusal = Refusal::of(error);
            let name = refusal.name().unwrap_or("engine");
            write!(
                f,
                "{name}: {} — the session is saved up to there: `tongs run -c PROMPT` goes on from it (`--session ID` for another), and `tongs chat -c` opens it",
                inert(refusal.what())
            )
        }
        // The error's text quotes the server (its `type`, its message), so it is written inert, as every other printed
        // server text is: a terminal acts on none of it.
        PlayError::Run { at, error } => {
            write!(f, "{}{}", inert(&error.to_string()), where_it_ran(at))
        }
        PlayError::Output(error) => f.write_str(&output_failed(error)),
        PlayError::Lagged { dropped } => write!(
            f,
            "events_lagged: {dropped} events were dropped before they were written, so the output may lack turns — read the journal under the state directory, and send the output somewhere that keeps up"
        ),
        PlayError::CancelNotReached { at, after, seen } => write!(
            f,
            "cancel_not_reached: {at}: the run ended after {seen} deltas, before `cancel {after}` fired — use a smaller count, or a prompt with a longer answer"
        ),
        PlayError::Task(error) => write!(
            f,
            "internal: the run's task failed: {error} — this is a defect in tongs; report it"
        ),
        PlayError::RunVanished { at } => write!(
            f,
            "internal: the run at {at} vanished before it ended — this is a defect in tongs; report it"
        ),
        PlayError::Incomplete(why) => fmt::Display::fmt(why, f),
    }
}

impl fmt::Display for Failure {
    /// `<name>: <what> — <next step>` (R3, design §11.2, §12): the line `tongs: ` is printed before.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Args(error) => error.fmt(f),
            Self::ConfigFile(error) => error.fmt(f),
            Self::StateDir(error) => error.fmt(f),
            Self::ScriptRead { path, error } => write!(
                f,
                "no_script: cannot read {}: {error} — check the path given to --script",
                path.display()
            ),
            Self::ScriptNotUtf8 { path, valid_up_to } => write!(
                f,
                "script_not_utf8: {} is not UTF-8 text (the first bad byte is at offset {valid_up_to}) — save the script as UTF-8",
                path.display()
            ),
            Self::Script { path, error } => script_refusal(f, path, error),
            Self::Reuse { error, origin } => {
                f.write_str(&attributed(&error.to_string(), origin, "--reuse"))
            }
            Self::Key(error) => error.fmt(f),
            Self::Endpoint { error, origin } => {
                f.write_str(&attributed(&error.to_string(), origin, "--endpoint"))
            }
            Self::Connect { error, from } => connect_text(error, from.as_deref(), f),
            Self::Ids(error) => error.fmt(f),
            Self::Launch(error) => error.fmt(f),
            Self::Config(error) => error.fmt(f),
            Self::Session(error) | Self::Open(error) => error.fmt(f),
            Self::SessionTooLarge(error) => write!(
                f,
                "{error}; the tools of the MCP servers are in it: pass --no-mcp, or list fewer servers under mcpServers in the config file"
            ),
            Self::List(error) | Self::Facts(error) => {
                write!(f, "{error} — check the state directory (--state-dir)")
            }
            Self::Prompt(error) => error.fmt(f),
            Self::ProjectFile(error) => f.write_str(&error.says(project::Asker::CommandLine)),
            Self::SystemFile(error) => f.write_str(&error.says()),
            Self::NoSessionToContinue {
                elsewhere,
                unrecorded,
                unreadable,
            } => nothing_to_continue(f, *elsewhere, *unrecorded, *unreadable),
            Self::OtherFolder {
                session,
                recorded,
                here,
            } => other_folder(f, *session, recorded, here),
            Self::OtherRoots {
                session,
                recorded,
                given,
            } => write!(
                f,
                "session_other_folders: session {session} was started with the folders {recorded} beside its work folder, and this start grants {given} — start it with the same `--add-dir` flags, or with none to have the recorded ones granted again (each must still exist), or start a new session",
                recorded = inert(recorded),
                given = inert(given)
            ),
            Self::AddDir(error) => f.write_str(&inert(&with_flag(
                &error.to_string(),
                "--add-dir/add_dirs",
            ))),
            Self::SessionEffort { name, why } => write!(f, "{name}: {why}"),
            Self::FolderNotRecorded { session, here } => write!(
                f,
                "session_folder_not_recorded: session {session} is older than the record of a session's folder, so it is not known to belong to {here} — pass --here to open it in {here} on purpose, or start a new session with `tongs chat`",
                here = inert(here)
            ),
            Self::FirstLineTooLong { session, bound } => first_line_too_long(f, *session, *bound),
            Self::SessionEngine(unplaced) => session_engine(f, unplaced),
            Self::Play(error) => play_failed(f, error),
            Self::Output(error) => f.write_str(&output_failed(error)),
            Self::Runtime(error) => write!(
                f,
                "internal: the async runtime could not start: {error} — the machine may be out of threads or memory"
            ),
            Self::NoEndpoint => write!(
                f,
                "no_endpoint: no server to talk to — pass --endpoint URL, export {ENDPOINT_VAR}=URL, or name an engine of the config file with --engine NAME (`tongs config --init` writes a starter file)"
            ),
            Self::Theme { given, origin } => f.write_str(&THEME.refusal(given, origin)),
            Self::Sandbox { given, origin } => f.write_str(&SANDBOX.refusal(given, origin)),
            Self::SandboxTemp { error, base } => f.write_str(&sandbox_temp_failed(error, base)),
            Self::SandboxRun(why) => write!(
                f,
                "{}: {} — work-folder was asked for by name, so no command may run unconfined and the run does not start; {}",
                why.name(),
                why.what(),
                why.next_step()
            ),
            Self::SessionId(error) => f.write_str(&with_flag(&error.to_string(), "--session")),
            Self::CurrentDir { error, asker } => write!(
                f,
                "no_work_folder: the current directory cannot be read: {error} — {}",
                asker.way_out()
            ),
            Self::Work { error, asker } => f.write_str(&inert(&work_refusal(error, *asker))),
            Self::Protect(error) => f.write_str(&protect_refusal(error)),
            Self::FrozenGlob(error) => write!(f, "{}", inert(&error.to_string())),
            Self::OutputSchemaRead { path, error } => output_schema_read(f, path, error),
            Self::OutputSchema { path, error } => output_schema_bad(f, path, error),
            Self::Memory(error) => error.fmt(f),
            Self::Mail(error) => error.fmt(f),
            Self::Tools(error) => write!(f, "internal: the built-in tools could not be made: {error} — this is a defect in tongs; report it"),
            Self::Hooks(error) => fmt::Display::fmt(error, f),
            Self::McpName(error) => mcp_name(f, error),
            Self::NotATerminal => f.write_str(
                "not_a_terminal: tongs chat draws on a terminal, and standard input or output is not one — run it in a terminal, or use tongs run for a script",
            ),
            Self::DumbTerminal { term } => dumb_terminal(f, term.as_deref()),
            Self::Chat(error) => error.fmt(f),
            Self::TimedOut { seconds } => timed_out(f, *seconds),
            Self::LoadingTimedOut { endpoint, seconds } => write!(
                f,
                "timed_out: {endpoint} was still loading its model after --timeout {seconds} s, so the run did not start — raise --timeout, or run again when the server has loaded it"
            ),
        }
    }
}

impl std::error::Error for Failure {}

fn output_schema_read(f: &mut fmt::Formatter<'_>, path: &Path, error: &io::Error) -> fmt::Result {
    write!(
        f,
        "output_schema_unreadable: could not read `{}`: {error} — pass an existing UTF-8 JSON Schema file to --output-schema",
        inert(&path.display().to_string())
    )
}

fn output_schema_bad(f: &mut fmt::Formatter<'_>, path: &Path, error: &SchemaError) -> fmt::Result {
    let raw = error.to_string();
    let text = inert(&raw);
    let raw_path = path.display().to_string();
    let path_text = inert(&raw_path);
    match text.split_once(" — ") {
        Some((what, next)) => write!(f, "{what} (`{path_text}`) — {next}"),
        None => write!(
            f,
            "{text} (`{path_text}`) — fix the JSON Schema file passed to --output-schema"
        ),
    }
}

#[cfg(test)]
mod tests;
