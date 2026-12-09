//! The command: arguments in, one of the four things out (a version, a help text, a script played, a chat), and the
//! [`Exit`] the process ends with. Everything that can fail is a [`Failure`]; `main` prints it and ends the process.
//!
//! The order is the order of cheapness, what the person typed first: the arguments, the script, the reuse fact, the
//! key, the endpoint, the state directory, and only then the network. A typo is named before the server is asked
//! anything.

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use tongs_core::engine::openai::{Bearer, Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{Engine, ModelName};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::ids::RandomIds;
use tongs_core::run::{Harness, HarnessConfig, SessionSpec};
use tongs_core::store::DirStore;

use crate::args::{self, Command, RunArgs, Server, Topic};
use crate::exit::Exit;
use crate::failure::{Failure, KeyError};
use crate::player::{self, Printer};
use crate::script::{self, Script};
use crate::state_dir::{self, Os};
use crate::{chat, eventlog, help, sessions};

/// The version line and the version in the help texts.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The subdirectory of the state directory that holds the sessions' journals.
pub(crate) const SESSIONS: &str = "sessions";

/// Reads an environment variable; the one function that touches the process's environment is `main`'s.
pub(crate) type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// Runs the command on its arguments (without the program name), writing the answer to `out` and, with `--events`,
/// the event log to `err`. A failure is written to `err` as `tongs: <failure>`.
pub(crate) fn execute(
    arguments: &[OsString],
    env: Env<'_>,
    os: Os,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Exit {
    match command(arguments, env, os, out, err) {
        Ok(exit) => exit,
        Err(failure) => {
            // R4 reason: if standard error itself is closed there is nowhere to say so; the exit code still tells.
            writeln!(err, "tongs: {failure}").ok();
            failure.exit()
        }
    }
}

fn command(
    arguments: &[OsString],
    env: Env<'_>,
    os: Os,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let text = match args::parse(arguments).map_err(Failure::Args)? {
        Command::Version => format!("tongs {VERSION}\n"),
        Command::Help(Topic::Top) => help::top(VERSION),
        Command::Help(Topic::Run) => help::run(VERSION),
        Command::Help(Topic::Chat) => help::chat(VERSION),
        Command::Help(Topic::Sessions) => help::sessions(VERSION),
        Command::Run(args) => return run(&args, env, os, out, err).map(|()| Exit::Ok),
        Command::Chat(args) => return chat::chat(&args, env, os, out),
        Command::Sessions(args) => return sessions::list(&args, env, os, out),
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
    script::parse(text).map_err(|error| Failure::Script {
        path: path.to_path_buf(),
        error,
    })
}

/// The bearer key named by `--key-env`, when one is.
fn key(name: Option<&str>, env: Env<'_>) -> Result<Option<Bearer>, Failure> {
    let Some(name) = name else { return Ok(None) };
    let unset = || {
        Failure::Key(KeyError::Unset {
            name: name.to_owned(),
        })
    };
    let value = env(name)
        .filter(|value| !value.is_empty())
        .ok_or_else(unset)?;
    let text = value.to_str().ok_or_else(|| {
        Failure::Key(KeyError::NotUnicode {
            name: name.to_owned(),
        })
    })?;
    Bearer::new(text).map(Some).map_err(|error| match error {
        tongs_core::engine::openai::SetupError::Token { why } => Failure::Key(KeyError::Unusable {
            name: name.to_owned(),
            why,
        }),
        other @ (tongs_core::engine::openai::SetupError::Endpoint { .. }
        | tongs_core::engine::openai::SetupError::Tls { .. }) => Failure::Endpoint(other),
    })
}

/// The engine's settings from the flags, checked in the order of cheapness: the reuse fact, the key, the endpoint.
/// Nothing here touches the network.
pub(crate) fn engine_config(
    server: &Server<'_>,
    env: Env<'_>,
) -> Result<(EngineFacts, OpenAiConfig), Failure> {
    let tenancy = server.exclusive.then_some(Tenancy::Exclusive);
    let facts = EngineFacts::from_flags(server.reuse, tenancy).map_err(Failure::Reuse)?;
    let bearer = key(server.key_env, env)?;
    let endpoint = Endpoint::parse(server.endpoint).map_err(Failure::Endpoint)?;
    let mut config = OpenAiConfig::new(endpoint);
    if let Some(bearer) = bearer {
        config = config.bearer(bearer);
    }
    if let Some(model) = server.model {
        config = config.model(ModelName::new(model));
    }
    Ok((facts, config))
}

fn run(
    args: &RunArgs,
    env: Env<'_>,
    os: Os,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    let script = load_script(&args.script)?;
    let (facts, config) = engine_config(&args.server(), env)?;
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let mut printer = Printer::new(out, err, args.show, args.events);
    runtime.block_on(async {
        let engine = OpenAi::connect(config).await.map_err(Failure::Connect)?;
        let id = engine.id().clone();
        let journal = state.join(SESSIONS);
        // One directory holds the journals and the facts a probe records; the run reads both.
        let store = Arc::new(DirStore::new(&journal));
        let ids = RandomIds::new().map_err(Failure::Ids)?;
        let harness = Harness::new(
            HarnessConfig::new(Arc::clone(&store) as _, Arc::new(ids))
                .engine(Arc::new(engine))
                .facts(id.clone(), facts)
                .fact_store(store),
        )
        .map_err(Failure::Config)?;
        let mut spec = SessionSpec::new().engine(id);
        if let Some(system) = &script.system {
            spec = spec.system(system.as_str());
        }
        if let Some(settings) = script.settings.clone() {
            spec = spec.settings(settings);
        }
        let session = harness.new_session(spec).await.map_err(Failure::Session)?;
        printer
            .log(&eventlog::session_line(&session.id(), &journal))
            .map_err(|error| Failure::Play {
                path: args.script.clone(),
                error: Box::new(error),
            })?;
        player::play(&session, &script, &mut printer)
            .await
            .map_err(|error| Failure::Play {
                path: args.script.clone(),
                error: Box::new(error),
            })
    })
}

#[cfg(test)]
mod tests;
