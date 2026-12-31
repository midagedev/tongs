pub(crate) mod current;
pub(crate) mod input;
pub(crate) mod project;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
use crate::player::{self, Lines, PlayError, Printer};
use crate::printed::{Stdout, best_effort_line};
use crate::reach;
use crate::script::{self, Place, Script};
use crate::situation::Today;
use crate::state_dir::{self, Os};
use crate::system::{self, Base, Listing, Parts};
use crate::{chat, doctor, eventlog, headless, help, loading, mail, memory, server, sessions};

const VERSION: &str = env!("CARGO_PKG_VERSION");

// PIN(2026-12-14): derived [d] from concurrent blocking lanes in a CLI process (1 active turn/tool/journal/DNS + 1
// history append + 1 UI refresh/branch/mention/list + 1 inbox/overlap; zero nested blocking waits).
pub(crate) const MAX_BLOCKING_THREADS: usize = 4;

// PIN(2026-12-14): derived [d] from Linux futex FIFO round-robin timeout so burst workers shrink within 1 s and idle
// workers exit between turns, returning chat to 2 threads and headless runs to 1 thread.
pub(crate) const BLOCKING_KEEP_ALIVE: Duration = Duration::from_secs(1);

pub(crate) fn build_runtime() -> Result<tokio::runtime::Runtime, Failure> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(MAX_BLOCKING_THREADS)
        .thread_keep_alive(BLOCKING_KEEP_ALIVE)
        .build()
        .map_err(Failure::Runtime)
}

const BUILD: Option<(&str, &str)> = match (
    option_env!("TONGS_BUILD_COMMIT"),
    option_env!("TONGS_BUILD_TARGET"),
) {
    (Some(commit), Some(target)) => Some((commit, target)),
    _ => None,
};

fn version_line(version: &str, build: Option<(&str, &str)>) -> String {
    match build {
        Some((commit, target)) => format!("tongs {version} ({commit} {target})\n"),
        None => format!("tongs {version}\n"),
    }
}

pub(crate) const SESSIONS: &str = "sessions";

pub(crate) type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

pub(crate) type Here<'a> = &'a dyn Fn() -> io::Result<PathBuf>;

#[derive(Clone, Debug)]
pub(crate) struct Process {
    pub(crate) os: Os,
    pub(crate) holder: Holder,
    pub(crate) attached: Attached,
    pub(crate) stdout: Stdout,
    pub(crate) today: Today,
    pub(crate) person: HeldEnv,
    pub(crate) invoked: OsString,
}

impl Process {
    pub(crate) const fn new(
        os: Os,
        holder: Holder,
        attached: Attached,
        stdout: Stdout,
        person: HeldEnv,
        invoked: OsString,
    ) -> Self {
        Self {
            os,
            holder,
            attached,
            stdout,
            today: Today::CLOCK,
            person,
            invoked,
        }
    }
}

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

pub(crate) fn refuse(failure: &Failure, err: &mut dyn Write) -> Exit {
    best_effort_line(err, format_args!("tongs: {failure}"));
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
        Command::Help(Topic::Server) => help::server(VERSION),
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
        Command::Server(args) => return server::run(&args, env, process, out),
        Command::Send(args) => return mail::send(&args, env, here, process, input, out),
    };
    out.write_all(text.as_bytes()).map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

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

pub(crate) fn engine_config(
    settings: &Resolved,
    env: Env<'_>,
) -> Result<(EngineFacts, OpenAiConfig), Failure> {
    let tenancy = settings.exclusive.then_some(Tenancy::Exclusive);
    let reuse = settings.reuse.as_ref();
    let facts = EngineFacts::from_flags(reuse.map(|reuse| reuse.value.as_str()), tenancy).map_err(
        |error| Failure::Reuse {
            error,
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
            let parts = Parts::new(base, file, None);
            Ok((
                Script::prompt(prompt.into_text(), parts.text(Listing::NoTools)),
                parts.project_notice(),
            ))
        }
    }
}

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
    // WHY: a run that needs no folder records none: the journal's absent folder is the named state `-` of `tongs
    // sessions`, never a guess.
    let cwd = Current::read(here);
    sandbox_refusal(settings.sandbox_choice()?, Probe::detect, || {
        kept_of(
            &cwd,
            settings.config_path.as_deref(),
            args.state_dir.as_deref(),
            env,
            os,
        )
    })?;
    if settings.endpoint.is_none() {
        return Err(Failure::Args(args::missing_endpoint()));
    }
    let (script, project_notice) =
        load_source(&args.source, &settings.system_source(), input, &cwd)?;
    let (facts, config) = engine_config(&settings, env)?;
    let told_first: Vec<String> = project_notice
        .into_iter()
        .chain(reach::row(config.endpoint(), settings.show))
        .collect();
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let work = cwd.work().cloned();
    let runtime = build_runtime()?;
    let (show, lines) = layout(args);
    let mut printer = Printer::new(out, err, show, args.events, lines, stdout);
    runtime.block_on(async {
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
                best_effort_line(&mut printer.err, loading::once(&address, limit.wait));
            }
        })
        .await
        .map_err(|error| limit.ended(error, |error| Failure::connect(error, &settings)))?;
        if !args.events {
            for row in &told_first {
                best_effort_line(&mut printer.err, row);
            }
        }
        let id = engine.id().clone();
        let window = headless::context_of(&settings, &engine).window();
        let journal = state.join(SESSIONS);
        let served = chat::Served {
            engine,
            facts,
            vision: settings.vision,
        };
        let (config, _store) = chat::engine_harness(served, &journal, holder)?;
        let config = config.limits(tongs_core::run::Limits {
            cuts: 0,
            retries: tongs_core::run::Retries {
                cut_streams: false,
                ..tongs_core::run::Retries::default()
            },
            ..tongs_core::run::Limits::default()
        });
        let harness = Harness::new(config).map_err(Failure::Config)?;
        let mut spec = SessionSpec::new()
            .engine(id)
            .wire(WireProfile {
                reasoning: settings.reasoning,
                ..WireProfile::default()
            })
            .extra_fields(settings.extra_body.clone());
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
        session.set_window(window).map_err(|error| {
            Failure::Play(Box::new(PlayError::Run {
                at: Place::Prompt,
                error,
            }))
        })?;
        printer
            .log(&eventlog::session_line(&session.id(), &journal))
            .map_err(|error| Failure::Play(Box::new(error)))?;
        let played = player::play(&session, &script, &mut printer).await;
        // WHY: a script's run says nothing of the server's cache, so a release that fails changes nothing it reports.
        drop(crate::release::at_end(&session).await);
        played.map_err(|error| Failure::Play(Box::new(error)))
    })
}

#[cfg(test)]
pub(crate) mod tests;
