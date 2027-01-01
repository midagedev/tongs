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
use tongs_core::probe::NoAnswer;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyError {
    Unset { name: String, origin: Origin },
    NotUnicode { name: String },
    Unusable { name: String, why: &'static str },
}

impl From<crate::config::Error> for Failure {
    fn from(error: crate::config::Error) -> Self {
        Self::ConfigFile(error)
    }
}

impl fmt::Display for KeyError {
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

#[derive(Debug)]
pub(crate) struct EffortUnsettled {
    pub(crate) effort: &'static str,
    pub(crate) origin: Origin,
    pub(crate) asked: NoAnswer,
}

impl fmt::Display for EffortUnsettled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            effort,
            origin,
            asked,
        } = self;
        f.write_str("effort_unsettled: ")?;
        match origin {
            Origin::File(at) => write!(
                f,
                "`{}` of {} asks for the effort `{effort}`",
                at.key,
                at.path.display()
            ),
            Origin::Flag | Origin::Env(_) => write!(f, "the effort `{effort}` was asked for"),
        }?;
        write!(
            f,
            " and no request was sent with it: the engine's entry declares no `effort_field`, and the server did not settle whether it takes a thinking budget ({asked}) — try again later, or set `effort_field` (reasoning_effort, thinking, template_kwargs or reasoning_budget) in the engine's entry in the config file, which asks nothing, or leave the effort out"
        )
    }
}

#[derive(Debug)]
pub(crate) enum Failure {
    Args(ArgError),
    ConfigFile(config::Error),
    StateDir(NoStateDir),
    ScriptRead {
        path: PathBuf,
        error: io::Error,
    },
    ScriptNotUtf8 {
        path: PathBuf,
        valid_up_to: usize,
    },
    Script {
        path: PathBuf,
        error: ScriptError,
    },
    Reuse {
        error: FactError,
        origin: Origin,
    },
    Key(KeyError),
    Endpoint {
        error: SetupError,
        origin: Origin,
    },
    Connect {
        error: ConnectError,
        from: Option<Box<Address>>,
    },
    Ids(IdsError),
    Launch(Box<LaunchError>),
    Config(ConfigError),
    Session(SessionError),
    SessionTooLarge(SessionError),
    Prompt(input::Error),
    ProjectFile(project::Error),
    SystemFile(system::FileError),
    Play(Box<PlayError>),
    Output(io::Error),
    Runtime(io::Error),
    NoEndpoint,
    Theme {
        given: String,
        origin: Origin,
    },
    Sandbox {
        given: String,
        origin: Origin,
    },
    SandboxTemp {
        error: io::Error,
        base: PathBuf,
    },
    SandboxRun(Unavailable),
    SessionId(ParseIdError),
    CurrentDir {
        error: io::Error,
        asker: Asker,
    },
    Work {
        error: WorkFolderError,
        asker: Asker,
    },
    Protect(WorkFolderError),
    FrozenGlob(FrozenGlobError),
    OutputSchemaRead {
        path: PathBuf,
        error: io::Error,
    },
    OutputSchema {
        path: PathBuf,
        error: SchemaError,
    },
    Memory(memory::Failed),
    Mail(mail::Failed),
    Tools(ToolError),
    Hooks(HookConfigError),
    McpName(McpError),
    Open(SessionError),
    List(StoreError),
    Facts(StoreError),
    NoSessionToContinue {
        elsewhere: usize,
        unrecorded: usize,
        unreadable: usize,
    },
    OtherFolder {
        session: SessionId,
        recorded: String,
        here: String,
    },
    OtherRoots {
        session: SessionId,
        recorded: String,
        given: String,
    },
    AddDir(WorkFolderError),
    SessionEffort {
        name: &'static str,
        why: String,
    },
    EffortUnsettled(EffortUnsettled),
    SessionBudgetUnsettled {
        asked: NoAnswer,
    },
    FolderNotRecorded {
        session: SessionId,
        here: String,
    },
    FirstLineTooLong {
        session: SessionId,
        bound: Bytes,
    },
    SessionEngine(Unplaced),
    NotATerminal,
    DumbTerminal {
        term: Option<String>,
    },
    Chat(ChatError),
    TimedOut {
        seconds: NonZeroU64,
    },
    LoadingTimedOut {
        endpoint: String,
        seconds: NonZeroU64,
    },
    AskingTimedOut {
        seconds: NonZeroU64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asker {
    Chat,
    Prompt,
    Config,
}

impl Asker {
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

fn counted(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("one {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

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

fn protect_refusal(error: &WorkFolderError) -> String {
    format!(
        "protected_path: the config file or the state directory cannot be placed in the work folder, so tongs cannot ask before a tool writes to it: {} — name them with --config and --state-dir by a plain path, or start the chat with --work on a folder that does not hold them",
        inert(&error.to_string())
    )
}

fn with_flag(text: &str, flag: &str) -> String {
    match text.split_once(": ") {
        Some((name, rest)) => format!("{name}: {flag} {rest}"),
        None => format!("{flag}: {text}"),
    }
}

fn attributed(text: &str, origin: &Origin, flag: &str) -> String {
    match origin {
        Origin::Flag => with_flag(text, flag),
        Origin::Env(var) => with_flag(text, &format!("${}", var.name())),
        Origin::File(at) => {
            format!("{} (in {})", with_flag(text, &at.key), at.path.display())
        }
    }
}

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

#[derive(Clone, Copy)]
enum Heard {
    Nothing,
    Another,
}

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

pub(crate) const fn of_status(status: u16) -> Exit {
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

const CONTEXT_FULL_STATUS: u16 = 400;

fn of_engine(error: &EngineError) -> Exit {
    match error {
        EngineError::Connect { .. } => Exit::Unavailable,
        EngineError::Http { status, .. } => of_status(*status),
        EngineError::ContextFull(_) => of_status(CONTEXT_FULL_STATUS),
        EngineError::StreamError { .. }
        | EngineError::StreamCut { .. }
        | EngineError::StreamStalled { .. }
        | EngineError::FirstTokenTimeout { .. }
        | EngineError::Cancelled { .. } => Exit::TryAgain,
        EngineError::Malformed { .. } => Exit::Protocol,
    }
}

pub(crate) fn of_probe(error: &OpenAiError) -> Exit {
    match error {
        OpenAiError::Connect { .. } => Exit::Unavailable,
        OpenAiError::Http { status, .. } => of_status(*status),
        OpenAiError::ContextFull { .. } => of_status(CONTEXT_FULL_STATUS),
        OpenAiError::StreamError { .. }
        | OpenAiError::StreamCut { .. }
        | OpenAiError::FirstTokenTimeout { .. } => Exit::TryAgain,
        OpenAiError::Malformed { .. } => Exit::Protocol,
    }
}

const fn of_unsettled(last: NoAnswer) -> Exit {
    match last {
        NoAnswer::Status(status) => of_status(status),
        NoAnswer::Connect | NoAnswer::QuotaSpent => Exit::Unavailable,
        NoAnswer::TimedOut | NoAnswer::Stream => Exit::TryAgain,
    }
}

fn of_run(error: &RunError) -> Exit {
    match error {
        RunError::Engine(error) | RunError::EngineWithImages { error, .. } => of_engine(error),
        RunError::RateLimited { .. } | RunError::EngineUnavailable { .. } => Exit::TryAgain,
        RunError::QuotaSpent { .. } => Exit::Unavailable,
        RunError::Journal(_) | RunError::EngineNotRecorded { .. } => Exit::CantCreate,
        RunError::Memory(_) | RunError::Inbox(_) | RunError::FrozenBaseline(_) => Exit::Config,
        RunError::FrozenRestore(_) => Exit::FrozenRestore,
        RunError::NothingToResume { .. }
        | RunError::ContextFull { .. }
        | RunError::ContextNotSent { .. }
        | RunError::ImagesNeedSight { .. }
        | RunError::ImageRefused { .. } => Exit::BadScript,
        RunError::Unreadable { .. } => Exit::Protocol,
        RunError::PromptBlocked { .. } => Exit::Refused,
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
        ConnectError::Named { state, .. } => match state {
            ServerState::Loading | ServerState::Busy { .. } => Exit::TryAgain,
            ServerState::Unauthorized => Exit::NoPermission,
        },
        ConnectError::TimedOut { .. } => Exit::TryAgain,
        ConnectError::Identity(_) => Exit::Config,
    }
}

impl Failure {
    pub(crate) fn connect(error: ConnectError, settings: &Resolved) -> Self {
        Self::Connect {
            error,
            from: settings.address().map(Box::new),
        }
    }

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
            | Self::Session(SessionError::Inbox(_) | SessionError::Wire(_))
            | Self::DumbTerminal { .. } => Exit::Config,
            Self::ScriptRead { .. } => Exit::NoScript,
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
            Self::Launch(error) => match &**error {
                LaunchError::TooLarge { .. } | LaunchError::Marker { .. } => Exit::Config,
                LaunchError::Exec { .. }
                | LaunchError::Handover { .. }
                | LaunchError::Receive { .. }
                | LaunchError::Handoff(_) => Exit::Internal,
                #[cfg(target_os = "linux")]
                LaunchError::Hardening(_) => Exit::Internal,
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
            Self::EffortUnsettled(EffortUnsettled { asked, .. })
            | Self::SessionBudgetUnsettled { asked } => of_unsettled(*asked),
            Self::TimedOut { .. } | Self::LoadingTimedOut { .. } | Self::AskingTimedOut { .. } => {
                Exit::TimedOut
            }
        }
    }
}

fn session_budget_unsettled(f: &mut fmt::Formatter<'_>, asked: NoAnswer) -> fmt::Result {
    write!(
        f,
        "effort_unsettled: the session's last request asked for a thinking budget, what this engine said of one is no longer kept, and the server did not settle it now ({asked}); nothing was sent — try again later, or set `effort_field` in the engine's entry in the config file, which asks nothing"
    )
}

fn script_refusal(f: &mut fmt::Formatter<'_>, path: &Path, error: &ScriptError) -> fmt::Result {
    write!(f, "{}: {}", error.name(), path.display())?;
    if let Some(line) = error.line() {
        write!(f, " line {line}")?;
    }
    write!(f, ": {} — {}", error.what(), error.next_step())
}

fn mcp_name(f: &mut fmt::Formatter<'_>, error: &McpError) -> fmt::Result {
    write!(
        f,
        "internal: {error} — the config file's rule for a server's name and the MCP client's disagree; report this as a tongs defect"
    )
}

const fn of_open(error: &SessionError) -> Exit {
    match error {
        SessionError::Locked { .. } | SessionError::HeldHere { .. } => Exit::TryAgain,
        SessionError::Journal(JournalError::Store(StoreError::NotFound { .. })) => Exit::Usage,
        SessionError::Journal(_) => Exit::CantCreate,
        SessionError::Inbox(_) | SessionError::Wire(_) => Exit::Config,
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

fn session_engine(f: &mut fmt::Formatter<'_>, unplaced: &Unplaced) -> fmt::Result {
    write!(
        f,
        "session_engine_unavailable: {} — the prompt was not sent; name the engine with --engine NAME or --endpoint URL to continue the session there, or leave out --session and -c to start a new one",
        inert(&unplaced.what())
    )
}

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

struct Words {
    name: &'static str,
    flag: &'static str,
    noun: &'static str,
    values: &'static str,
}

const THEME: Words = Words {
    name: "bad_theme",
    flag: "--theme",
    noun: "a theme",
    values: "dark, light, forge, tokyo-night, catppuccin, rose-pine or mono (with optional -dark or -light)",
};

const SANDBOX: Words = Words {
    name: "bad_sandbox",
    flag: "--sandbox",
    noun: "a sandbox level",
    values: "work-folder or off",
};

impl Words {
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

fn sandbox_temp_failed(error: &io::Error, base: &Path) -> String {
    format!(
        "sandbox_temp_failed: cannot make the session's temp folder in {}: {error} — set TMPDIR to a folder you can write, or start with --sandbox off",
        base.display()
    )
}

fn timed_out(f: &mut fmt::Formatter<'_>, seconds: NonZeroU64) -> fmt::Result {
    write!(
        f,
        "timed_out: the run was still going after --timeout {seconds} s, so it was stopped, and so was the tool it had running — the session is saved up to there: raise --timeout, or `tongs run -c PROMPT` goes on from it"
    )
}

fn asking_timed_out(f: &mut fmt::Formatter<'_>, seconds: NonZeroU64) -> fmt::Result {
    write!(
        f,
        "timed_out: the server had not settled whether it takes a thinking budget after --timeout {seconds} s, so the run did not start — raise --timeout, run again later, or set `effort_field` in the engine's entry in the config file, which asks nothing"
    )
}

fn where_it_ran(at: &Place) -> String {
    match at {
        Place::Line(line) => format!(" ({line})"),
        Place::Prompt => String::new(),
    }
}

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
            Self::AskingTimedOut { seconds } => asking_timed_out(f, *seconds),
            Self::EffortUnsettled(error) => error.fmt(f),
            Self::SessionBudgetUnsettled { asked } => session_budget_unsettled(f, *asked),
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
