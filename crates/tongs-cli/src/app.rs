//! The command: arguments in, one of the four things out (a version, a help text, a script played, a chat), and the
//! [`Exit`] the process ends with. Everything that can fail is a [`Failure`]; `main` prints it and ends the process.
//!
//! The order is the order of cheapness, what the person typed first: the arguments, the config file, the script (or the
//! prompt, with the standard input that goes with it and the project file it reads), the reuse fact, the key, the
//! endpoint, the state directory, and only then the network. A typo is named before the server is asked anything.
//!
//! - [`input`]: the prompt of `tongs run -p`, with the standard input that goes with it.
//! - [`project`]: the project's instruction file, which a new session's system text is made from.
//! - [`current`]: the folder the command is run in, or none and why.

pub(crate) mod current;
pub(crate) mod input;
pub(crate) mod project;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use tongs_core::clock::SystemClock;
use tongs_core::engine::openai::{
    Bearer, ConnectError, Endpoint, OpenAi, OpenAiConfig, SetupError, Wait,
};
use tongs_core::engine::{Engine, ModelName};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::run::{Harness, SessionSpec, TokioTimer};
use tongs_core::store::Holder;
use tongs_core::tools::{HeldEnv, Kept, Probe, Protected, Sandbox, SandboxChoice, SandboxState};
use tongs_core::wire::WireProfile;

use self::current::Current;
use self::input::{Input, Prompt};
use self::project::{Presence, Project};
use crate::args::{
    self, Attached, Command, ProjectFile, RunArgs, RunSource, SessionsAction, Topic,
};
use crate::config::{self, Origin, Resolved, Setting};
use crate::exit::Exit;
use crate::failure::{Asker, Failure, KeyError};
use crate::player::{self, Lines, Printer};
use crate::printed::Stdout;
use crate::reach;
use crate::script::{self, Script};
use crate::situation::Today;
use crate::state_dir::{self, Os};
use crate::system::{self, Base, Listing, Parts};
use crate::{chat, doctor, eventlog, headless, help, loading, mail, memory, sessions};

/// The version line and the version in the help texts.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The commit and the target triple this binary was built from, as `build.rs` named them; `None` when it could not name
/// the commit (a source tarball, no `git`, no `TONGS_BUILD_SHA`).
const BUILD: Option<(&str, &str)> = match (
    option_env!("TONGS_BUILD_COMMIT"),
    option_env!("TONGS_BUILD_TARGET"),
) {
    (Some(commit), Some(target)) => Some((commit, target)),
    _ => None,
};

/// The `--version` line: `tongs 0.1.0 (<commit> <target>)` for a build that names its commit, else `tongs 0.1.0`.
fn version_line(version: &str, build: Option<(&str, &str)>) -> String {
    match build {
        Some((commit, target)) => format!("tongs {version} ({commit} {target})\n"),
        None => format!("tongs {version}\n"),
    }
}

/// The subdirectory of the state directory that holds the sessions' journals.
pub(crate) const SESSIONS: &str = "sessions";

/// Reads an environment variable; the one function that touches the process's environment is `main`'s.
pub(crate) type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// Reads the process's current directory, the work folder of a command that has no `--work`; the one function that does
/// is `main`'s, as for [`Env`] (R18), so that a test hands in the folder it made and not the folder it was started in.
pub(crate) type Here<'a> = &'a dyn Fn() -> io::Result<PathBuf>;

/// What this process is, read once at the top of `main` and handed down (R18: only the CLI reads a process's inputs):
/// the platform whose rules place the state, and the holder the process names itself as in a session's lock file, so
/// that
/// a lock one of its stores took is this process's to every other store of it and no other process's.
#[derive(Clone, Debug)]
pub(crate) struct Process {
    /// The platform.
    pub(crate) os: Os,
    /// The process's name in lock files.
    pub(crate) holder: Holder,
    /// Whether a person is at a terminal: what `tongs` typed alone means.
    pub(crate) attached: Attached,
    /// Whether standard output is a terminal: the model's text is written out for a screen there and left as it is
    /// elsewhere.
    pub(crate) stdout: Stdout,
    /// Where the date of a place note comes from: the clock (what a test through the binary measures by `date -u`).
    pub(crate) today: Today,
    /// The person's environment, whole: what their own commands and their editor are started with. It is held here
    /// because this process's own environment holds only what a library reads (`launch`).
    pub(crate) person: HeldEnv,
}

impl Process {
    /// A process on platform `os` that calls itself `holder`, started `attached` as it is with standard output
    /// `stdout`, for a person whose environment is `person`.
    pub(crate) const fn new(
        os: Os,
        holder: Holder,
        attached: Attached,
        stdout: Stdout,
        person: HeldEnv,
    ) -> Self {
        Self {
            os,
            holder,
            attached,
            stdout,
            today: Today::CLOCK,
            person,
        }
    }
}

/// Runs the command on its arguments (without the program name), writing the answer to `out` and, with `--events`,
/// the event log to `err`. A failure is written to `err` as `tongs: <failure>`. The standard input is this process's.
pub(crate) fn execute(
    arguments: &[OsString],
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Exit {
    execute_with(arguments, env, here, process, Input::host(), out, err)
}

/// [`execute`] with the standard input handed in, so that a test runs a prompt without a process's real input.
pub(crate) fn execute_with(
    arguments: &[OsString],
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    input: Input<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Exit {
    match command(arguments, env, here, process, input, out, err) {
        Ok(exit) => exit,
        Err(failure) => refuse(&failure, err),
    }
}

/// Writes `failure` to `err` as `tongs: <failure>` and gives the exit code it ends the process with.
pub(crate) fn refuse(failure: &Failure, err: &mut dyn Write) -> Exit {
    // R4 reason: if standard error itself is closed there is nowhere to say so; the exit code still tells.
    writeln!(err, "tongs: {failure}").ok();
    failure.exit()
}

fn command(
    arguments: &[OsString],
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    input: Input<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let text = match args::parse(arguments, process.attached).map_err(Failure::Args)? {
        Command::Version => version_line(VERSION, BUILD),
        Command::Help(Topic::Top) => help::top(VERSION),
        Command::Help(Topic::Run) => help::run(VERSION),
        Command::Help(Topic::Chat) => help::chat(VERSION),
        Command::Help(Topic::Sessions) => help::sessions(VERSION),
        Command::Help(Topic::Memory) => help::memory(VERSION),
        Command::Help(Topic::Config) => help::config(VERSION),
        Command::Help(Topic::Doctor) => help::doctor(VERSION),
        Command::Help(Topic::Send) => help::send(VERSION),
        Command::Help(Topic::Completions) => help::completions(VERSION),
        Command::Completions(shell) => crate::completions::render(shell),
        Command::Run(args) => {
            return run(&args, env, here, process, input, out, err).map(|()| Exit::Ok);
        }
        Command::Agent(args) => return headless::run(&args, env, here, process, input, out, err),
        Command::Chat(args) => return chat::chat(&args, env, here, process, out, err),
        Command::Sessions(args) => {
            return match &args.action {
                SessionsAction::List(list) => sessions::list(list, env, here, process, out),
                SessionsAction::Export(export) => sessions::export(export, env, process, out),
            };
        }
        Command::Memory(args) => return memory::command(&args, env, here, process, out),
        Command::Config(args) => return config::show(&args, env, here, process.os, out, err),
        Command::Doctor(args) => return doctor::run(&args, env, process, out),
        Command::Send(args) => return mail::send(&args, env, here, process, input, out),
    };
    out.write_all(text.as_bytes()).map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

/// Reads and parses the script file. Blocking file IO, done before the runtime starts (R19).
fn load_script(path: &Path) -> Result<Script, Failure> {
    let bytes = std::fs::read(path).map_err(|error| Failure::ScriptRead {
        path: path.to_path_buf(),
        error,
    })?;
    let text = std::str::from_utf8(&bytes).map_err(|error| Failure::ScriptNotUtf8 {
        path: path.to_path_buf(),
        valid_up_to: error.valid_up_to(),
    })?;
    script::parse(path, text).map_err(|error| Failure::Script {
        path: path.to_path_buf(),
        error,
    })
}

/// The bearer key named by `--key-env` or the engine's `key_env`, when one is.
fn key(setting: Option<&Setting>, env: Env<'_>) -> Result<Option<Bearer>, Failure> {
    let Some(Setting {
        value: name,
        origin,
    }) = setting
    else {
        return Ok(None);
    };
    let unset = || {
        Failure::Key(KeyError::Unset {
            name: name.clone(),
            origin: origin.clone(),
        })
    };
    let value = env(name)
        .filter(|value| !value.is_empty())
        .ok_or_else(unset)?;
    let text = value
        .to_str()
        .ok_or_else(|| Failure::Key(KeyError::NotUnicode { name: name.clone() }))?;
    Bearer::new(text).map(Some).map_err(|error| match error {
        SetupError::Token { why } => Failure::Key(KeyError::Unusable {
            name: name.clone(),
            why,
        }),
        other @ (SetupError::Endpoint { .. }
        | SetupError::Route { .. }
        | SetupError::Tls { .. }) => Failure::Connect {
            error: ConnectError::Setup(other),
            from: None,
        },
    })
}

/// The engine's settings from the resolved ones, checked in the order of cheapness: the reuse fact, the key, the
/// endpoint. Nothing here touches the network.
///
/// # Errors
///
/// [`Failure::NoEndpoint`] when no flag, variable or engine gave the server's address; then the refusal of the first
/// of the reuse fact, the key and the endpoint that cannot be used, naming the flag, variable or config key it came
/// from.
pub(crate) fn engine_config(
    settings: &Resolved,
    env: Env<'_>,
) -> Result<(EngineFacts, OpenAiConfig), Failure> {
    let tenancy = settings.exclusive.then_some(Tenancy::Exclusive);
    let reuse = settings.reuse.as_ref();
    let facts = EngineFacts::from_flags(reuse.map(|reuse| reuse.value.as_str()), tenancy).map_err(
        |error| Failure::Reuse {
            error,
            // Only a reuse value can be refused, so the `Flag` for no value is never read.
            origin: reuse.map_or(Origin::Flag, |reuse| reuse.origin.clone()),
        },
    )?;
    let bearer = key(settings.key_env.as_ref(), env)?;
    let given = settings.endpoint.as_ref().ok_or(Failure::NoEndpoint)?;
    let endpoint = Endpoint::parse(&given.value).map_err(|error| Failure::Endpoint {
        error,
        origin: given.origin.clone(),
    })?;
    let mut config = OpenAiConfig::new(endpoint);
    if let Some(bearer) = bearer {
        config = config.bearer(bearer);
    }
    if let Some(model) = &settings.model {
        config = config.model(ModelName::new(model));
    }
    Ok((facts, config))
}

/// The project file as a new session of `policy` meets it: not looked for, or what the current directory's root holds
/// under its name. A directory that cannot be used is a failure only when the file is looked for.
pub(crate) fn read_project(policy: ProjectFile, cwd: &Current) -> Result<Project, Failure> {
    match policy {
        ProjectFile::Skip => Ok(Project::Skipped),
        ProjectFile::Read => {
            let (folder, _) = cwd.required(Asker::Prompt)?;
            Presence::look(folder)
                .map(Project::Looked)
                .map_err(Failure::ProjectFile)
        }
    }
}

/// The run's script: the file a script run names, or the one turn of `-p`, whose system text is what `system` chooses for a
/// session with no tools and the folder's project file (a script's own `system` line is its text, whatever the setting).
///
/// With the script, what the person is told of which project file it was made from, where that is not the plain case of
/// an `AGENTS.md` alone ([`Parts::project_notice`]); a script never reads one.
fn load_source(
    source: &RunSource,
    system: &system::Source,
    input: Input<'_>,
    cwd: &Current,
) -> Result<(Script, Option<String>), Failure> {
    match source {
        RunSource::Script(path) => load_script(path).map(|script| (script, None)),
        RunSource::Prompt {
            text,
            project: policy,
        } => {
            let prompt = Prompt::compose(text, input).map_err(Failure::Prompt)?;
            let base = Base::read(system).map_err(Failure::SystemFile)?;
            let file = read_project(*policy, cwd)?;
            // A `-p` run is a measurement: its system text is what `system` chooses and the project file, and no reply
            // language is told it (the flag is of `tongs run PROMPT`, and a `-p` run refuses it).
            let parts = Parts::new(base, file, None);
            Ok((
                Script::prompt(prompt.into_text(), parts.text(Listing::NoTools)),
                parts.project_notice(),
            ))
        }
    }
}

/// The sandbox's one rule for `tongs run -p` and `--script`, which have no tools and so confine nothing (`tongs run
/// PROMPT` settles its sandbox where it makes its tools, [`chat::tools_of`]): when the config file's
/// `sandbox` says `work-folder` and this machine cannot give it (no engine, or a place of tongs's own inside the folder
/// that the engine cannot keep read-only), the run does not start, because nothing may run unconfined on a level asked
/// for by name. The state is settled by the function a chat settles its own with, so a run and a chat in one folder
/// never part. Nothing asked, or `off`, is no refusal whatever the machine or the folder holds: the machine is not
/// asked and the folder is not looked at (`probe` and `kept` are called for `work-folder` alone).
///
/// # Errors
///
/// [`Failure::SandboxRun`] naming the reason.
fn sandbox_refusal(
    choice: SandboxChoice,
    probe: impl FnOnce() -> Probe,
    kept: impl FnOnce() -> Vec<Kept>,
) -> Result<(), Failure> {
    if let SandboxChoice::Named(Sandbox::WorkFolder) = choice
        && let SandboxState::Refused(why) = SandboxState::resolve(choice, &probe(), None, &kept())
    {
        return Err(Failure::SandboxRun(why));
    }
    Ok(())
}

/// The places of tongs's own that the folder of a run holds, found as a chat finds them ([`Protected::new`]): the config
/// file in force, a relative one taken from the folder, and the state directory, the flag's or the first variable's.
/// None when there is no folder or a place cannot be placed: a run has no command to hold to a sandbox, so it is not
/// stopped for a protection it does not need, and it ends later on that folder by its own name or records none (R4
/// reason).
fn kept_of(
    current: &Current,
    config: Option<&Path>,
    state_flag: Option<&Path>,
    env: Env<'_>,
    os: Os,
) -> Vec<Kept> {
    let Current::Folder { path, work } = current else {
        return Vec::new();
    };
    let config = config.map(|config| path.join(config));
    let state = state_dir::resolve(os, state_flag, env).ok();
    Protected::new(work, config.as_deref(), state.as_deref())
        .map(|protected| Kept::of(&protected))
        .unwrap_or_default()
}

/// How the output is laid out: a prompt's answer is what a person asked for, so it is always shown and its line is
/// moved aside; a script's output is the lines, and the text only with `--show`.
fn layout(args: &RunArgs) -> (bool, Lines) {
    match args.source {
        RunSource::Script(_) => (args.show, Lines::Stdout),
        RunSource::Prompt { .. } => (true, Lines::Stderr),
    }
}

fn run(
    args: &RunArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    input: Input<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    let Process {
        os, holder, stdout, ..
    } = *process;
    let settings = config::settings(os, args.config.as_deref(), &args.flags(), env)
        .map_err(Failure::ConfigFile)?;
    // Asked for once: for the sandbox's rule, which may end the run here; for the project file a prompt reads; and for
    // the folder the session records as the one it was started in. A script never reads a file from it, so what a script
    // sends does not depend on it; a directory that cannot be used stops only a run that needs it, and a run that does
    // not records no folder (R4 reason: the journal's absent folder is the named state `-` of `tongs sessions`, never a
    // guess).
    let cwd = Current::read(here);
    // Before anything is read: a sandbox asked for by name that this machine cannot give runs nothing.
    sandbox_refusal(settings.sandbox_choice()?, Probe::detect, || {
        kept_of(
            &cwd,
            settings.config_path.as_deref(),
            args.state_dir.as_deref(),
            env,
            os,
        )
    })?;
    // Before the script is read: the flag is required unless the environment or an engine gives the address.
    if settings.endpoint.is_none() {
        return Err(Failure::Args(args::missing_endpoint()));
    }
    let (script, project_notice) =
        load_source(&args.source, &settings.system_source(), input, &cwd)?;
    let (facts, config) = engine_config(&settings, env)?;
    // Said once on stderr beside the loading line: which project file the prompt's text came from, and that the engine is
    // not on this machine. Not with `--events`, whose stderr is JSON lines.
    let told_first: Vec<String> = project_notice
        .into_iter()
        .chain(reach::row(config.endpoint(), settings.show))
        .collect();
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let work = cwd.work().cloned();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let (show, lines) = layout(args);
    let mut printer = Printer::new(out, err, show, args.events, lines, stdout);
    runtime.block_on(async {
        // A server that is loading its model is waited for as long as the transport waits for a silent one, and said once
        // on stderr (not with `--events`, whose stderr is JSON lines).
        let limit = loading::Limit::of(&config, None);
        let address = config.endpoint().to_string();
        let wait = Wait {
            clock: &SystemClock,
            timer: &TokioTimer,
            limit: limit.wait,
        };
        let mut told = args.events;
        let engine = OpenAi::connect_ready(config, &wait, &mut |_| {
            if !told {
                told = true;
                // R4 reason: a courtesy line; a standard error that is gone has nowhere to take it, and the wait goes on.
                writeln!(printer.err, "{}", loading::once(&address, limit.wait)).ok();
            }
        })
        .await
        .map_err(|error| limit.ended(error, |error| Failure::connect(error, &settings)))?;
        if !args.events {
            for row in &told_first {
                // R4 reason: a courtesy line, as the loading line above is.
                writeln!(printer.err, "{row}").ok();
            }
        }
        let id = engine.id().clone();
        let journal = state.join(SESSIONS);
        // One directory holds the journals, the facts a probe records and the images of a session; the run reads all
        // three. The images of a session this run reopens are read from the blob files beside its journal: a run lists no
        // tools, so it makes none, but a session a chat made may hold some, and sending it again sends the same bytes.
        let served = chat::Served {
            engine,
            facts,
            vision: settings.vision,
        };
        let (config, _store) = chat::engine_harness(served, &journal, holder)?;
        // A script measures what the server does with the requests it names: an answer cut at the length limit is its
        // outcome line, and no go-on request is added to it (design §6.3).
        let config = config.limits(tongs_core::run::Limits {
            cuts: 0,
            ..tongs_core::run::Limits::default()
        });
        let harness = Harness::new(config).map_err(Failure::Config)?;
        // No tools are listed, so the folder grants nothing: it is what the journal records the session as started in.
        let mut spec = SessionSpec::new().engine(id).wire(WireProfile {
            reasoning: settings.reasoning,
            ..WireProfile::default()
        });
        if let Some(work) = work {
            spec = spec.work(work);
        }
        if let Some(system) = script.system.clone() {
            spec = spec.system(system);
        }
        if let Some(settings) = script.settings.clone() {
            spec = spec.settings(settings);
        }
        let session = harness.new_session(spec).await.map_err(Failure::Session)?;
        printer
            .log(&eventlog::session_line(&session.id(), &journal))
            .map_err(|error| Failure::Play(Box::new(error)))?;
        player::play(&session, &script, &mut printer)
            .await
            .map_err(|error| Failure::Play(Box::new(error)))
    })
}

#[cfg(test)]
pub(crate) mod tests;
