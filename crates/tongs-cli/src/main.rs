#![forbid(unsafe_code)]

mod adddir;
mod app;
mod args;
mod capped;
mod chat;
mod civil;
mod completions;
mod config;
mod doctor;
mod effort;
mod eventlog;
mod exit;
mod failure;
mod headless;
mod help;
mod hooks;
mod language;
mod launch;
mod lines;
mod loading;
mod mail;
mod mcp;
mod memory;
mod player;
mod printed;
mod reach;
mod release;
mod rows;
mod script;
mod served;
mod server;
mod sessions;
mod signals;
mod situation;
mod skills;
mod speed;
mod starter_skills;
mod state_dir;
mod system;

use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;

use tongs_core::store::Holder;

use crate::app::Process;
use crate::args::Attached;
use crate::failure::Failure;
use crate::printed::Stdout;

#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place the CLI reads the environment; every other module gets it as a function"
)]
fn process_vars() -> Vec<(OsString, OsString)> {
    std::env::vars_os().collect()
}

fn here() -> io::Result<PathBuf> {
    std::env::current_dir()
}

fn attached() -> Attached {
    if chat::is_terminal() {
        Attached::Terminal
    } else {
        Attached::Elsewhere
    }
}

fn stdout() -> Stdout {
    if io::stdout().is_terminal() {
        Stdout::Terminal
    } else {
        Stdout::Elsewhere
    }
}

fn holder() -> Result<Holder, Failure> {
    Holder::random(std::process::id()).map_err(Failure::Ids)
}

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let arguments: Vec<OsString> = argv.iter().skip(1).cloned().collect();
    let (mut out, mut err) = (io::stdout().lock(), io::stderr().lock());
    let invoked = argv.first().cloned().unwrap_or_default();
    let environment = std::env::current_exe()
        .map_err(|error| launch::LaunchError::Exec {
            program: PathBuf::from("the running program"),
            error,
        })
        .and_then(|program| launch::enter(&process_vars(), &launch::Start { program, argv }));
    let environment = match environment {
        Ok(environment) => environment,
        Err(error) => {
            return ExitCode::from(app::refuse(&Failure::Launch(Box::new(error)), &mut err).code());
        }
    };
    // WHY: after `enter`, not before: the first image's `exec` would close a marked descriptor, and `--config <(...)`
    // names one that is read later.
    #[cfg(unix)]
    tongs_core::inherit::mark_inherited_descriptors();
    let var = |name: &str| environment.get(name);
    let exit = match holder() {
        Ok(holder) => app::execute(
            &arguments,
            &var,
            &here,
            &Process::new(
                state_dir::Os::host(),
                holder,
                attached(),
                stdout(),
                environment.person(),
                invoked,
            ),
            &mut out,
            &mut err,
        ),
        Err(failure) => app::refuse(&failure, &mut err),
    };
    ExitCode::from(exit.code())
}
