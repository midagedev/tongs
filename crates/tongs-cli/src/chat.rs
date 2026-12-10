//! `tongs chat` (design §11.2, §11.4): a session talked to in this terminal, drawn by `tongs-tui` inline, so the
//! transcript stays in the terminal's scrollback.
//!
//! Everything that can be refused is refused before the terminal is taken, cheapest first: the flags, the config file,
//! the theme, the endpoint, the session id, the key, the state directory, the work folder, the terminal, then the
//! server and the session. Only then does [`runtime::run`] take the terminal; it gives it back on every way out.
//!
//! - [`map`]: the core's events in the UI's words (pure).
//! - [`listing`]: the saved sessions as the session list's cards (pure).
//! - [`keys`]: who gets a key: the open prompt, then the running turn's cancel, then the composer (pure).
//! - [`controller`]: the chat's state and rules, no I/O.
//! - [`restore`]: a reopened session's transcript, replayed into the UI.
//! - [`approver`]: the approver that asks the person through the UI.
//! - [`term`]: the terminal's modes, size and input thread.
//! - [`runtime`]: the loop that joins them.

mod approver;
mod change;
mod controller;
mod keys;
mod listing;
mod map;
mod restore;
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
use tongs_core::engine::Engine;
use tongs_core::engine::openai::OpenAi;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, Toolset};
use tongs_core::store::DirStore;
use tongs_core::tools::{LocalExecutor, SchemaSubset, ShellConfig, ShellEnv, Toolbox};
use tongs_core::workfolder::WorkFolder;
use tongs_tui::{Config, Depth, Motion, Theme, UiEvent};

pub(crate) use keys::KEYS;

use crate::app::{Env, SESSIONS, engine_config};
use crate::args::{ChatArgs, Opening};
use crate::config::{self, Setting};
use crate::exit::Exit;
use crate::failure::Failure;
use crate::state_dir::{self, Os};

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
                "signals_failed: the chat could not listen for Ctrl-C and hang-ups: {error} — report this as a tongs defect"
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

/// The colours the terminal shows, from what it says of itself: `COLORTERM` for 24-bit colour, `TERM` for 256.
fn depth(env: Env<'_>) -> Depth {
    let says = |name: &str, words: &[&str]| {
        env(name)
            .and_then(|value| value.into_string().ok())
            .is_some_and(|value| words.iter().any(|word| value.contains(word)))
    };
    if says("COLORTERM", &["truecolor", "24bit"]) {
        Depth::TrueColor
    } else if says("TERM", &["256color"]) {
        Depth::Ansi256
    } else {
        Depth::Ansi16
    }
}

/// The shell's environment: the listed variables that are set and are text.
fn shell_env(env: Env<'_>) -> ShellEnv {
    ShellEnv::new(SHELL_VARS.iter().filter_map(|name| {
        env(name)
            .and_then(|value| value.into_string().ok())
            .map(|value| (*name, value))
    }))
}

/// The work folder: `--work`, else the current directory.
/// The person's home folder, which the chat writes folders under as `~`.
fn home(env: Env<'_>) -> Option<String> {
    env("HOME")
        .and_then(|home| home.into_string().ok())
        .filter(|home| !home.is_empty())
}

fn work_folder(given: Option<&Path>) -> Result<WorkFolder, Failure> {
    let path = match given {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir().map_err(Failure::CurrentDir)?,
    };
    WorkFolder::new([&path]).map_err(Failure::Work)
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
    os: Os,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let settings = config::settings(os, args.config.as_deref(), &args.flags(), env)
        .map_err(Failure::ConfigFile)?;
    let theme = theme(settings.theme.as_ref())?;
    let endpoint = settings
        .endpoint
        .as_ref()
        .map(|setting| setting.value.clone())
        .ok_or(Failure::NoEndpoint)?;
    let resume = match &args.opening {
        Opening::New => None,
        Opening::Resume(text) => Some(text.parse::<SessionId>().map_err(Failure::SessionId)?),
    };
    // `settings.mcp_servers` is the list the file gives for the harness's MCP client; the chat does not start them yet.
    let (facts, config) = engine_config(&settings, env)?;
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let work = work_folder(args.work.as_deref())?;
    let home = home(env);
    let folder = map::under_home(
        &work.roots().into_iter().next().unwrap_or_default(),
        home.as_deref(),
    );
    if !term::is_terminal() {
        return Err(Failure::NotATerminal);
    }
    let (cols, rows) = term::size().map_err(|_| Failure::NotATerminal)?;
    let ui = Config {
        cols,
        rows,
        theme,
        depth: depth(env),
        motion: if settings.reduced_motion {
            Motion::Reduced
        } else {
            Motion::Full
        },
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let shell = ShellConfig {
        env: shell_env(env),
        ..ShellConfig::default()
    };
    let (id, exit) = runtime.block_on(async {
        let engine = OpenAi::connect(config).await.map_err(Failure::Connect)?;
        let engine_id = engine.id().clone();
        let opened = UiEvent::Opened {
            model: engine_id.served_model.as_str().to_owned(),
            engine: served_by(&engine_id.backend, &endpoint),
            folder,
        };
        let journal = state.join(SESSIONS);
        let store = Arc::new(DirStore::new(&journal));
        let ids = RandomIds::new().map_err(Failure::Ids)?;
        let (asks_sent, asks) = mpsc::channel(ASKS);
        let mut harness = HarnessConfig::new(Arc::clone(&store) as _, Arc::new(ids))
            .engine(Arc::new(engine))
            .facts(engine_id.clone(), facts)
            .fact_store(Arc::clone(&store) as _);
        let mut names = Vec::new();
        if !args.no_tools {
            let registry =
                Toolbox::builtin_registry(SchemaSubset::BLOOMERY).map_err(Failure::Tools)?;
            names = registry
                .specs()
                .map(|spec| spec.name().as_str().to_owned())
                .collect();
            harness = harness.tools(
                Toolset::new(
                    registry,
                    Arc::new(approver::TerminalApprover::new(asks_sent)),
                    Arc::new(LocalExecutor::default()),
                )
                .shell(shell),
            );
        }
        let harness = Harness::new(harness).map_err(Failure::Config)?;
        let (session, replay) = match resume {
            None => {
                let spec = SessionSpec::new()
                    .engine(engine_id.clone())
                    .tools(names)
                    .work(work.clone());
                let session = harness.new_session(spec).await.map_err(Failure::Session)?;
                (session, restore::Replay::default())
            }
            Some(id) => runtime::open(&harness, id, work.clone())
                .await
                .map_err(Failure::Open)?,
        };
        let live = runtime::Live {
            opening: controller::Opening {
                session: session.id(),
                opened,
                home,
                replay,
                resumed: resume.is_some(),
            },
            session,
            asks,
            config: ui,
            saved: runtime::Saved {
                harness,
                store,
                engine: engine_id,
                work,
            },
        };
        Ok::<_, Failure>(runtime::run(live).await)
    })?;
    // The id is printed whatever the chat's end, so a chat that failed can be reopened where it stopped; it is the
    // session open at the end, which one chosen in the list may have taken the first's place as.
    writeln!(
        out,
        "session {id}: resume it with `tongs chat --session {id}`"
    )
    .map_err(Failure::Output)?;
    exit.map_err(Failure::Chat)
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
