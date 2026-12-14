//! The `tongs` command (design §11.2): `tongs chat`, a session talked to in this terminal; `tongs run`, one outcome
//! line a model turn for a script or one prompt; `tongs sessions`, the journals on disk; `tongs config`, the config file
//! and the settings it gives; and `tongs doctor`, what a server can do and what tongs will do about each gap.
//!
//! The crate is a thin skin on `tongs-core`: [`args`] reads the command line from one table that also writes `--help`
//! ([`help`]); [`script`] reads a script; [`app`] builds the harness and [`player`] runs the script on it, writing the
//! outcome lines ([`lines`]) and, on request, the text and the event log ([`eventlog`]); [`chat`] runs the terminal
//! chat; [`doctor`] asks a server its questions; [`config`] reads the config file and combines it with the flags and the environment into the settings both
//! commands run with; [`failure`] is the one enum every refusal is, and [`exit`] the one enum of exit codes; [`printed`]
//! is how a path from a journal or the disk is written in a line or in a command.

#![forbid(unsafe_code)]

mod adddir;
mod app;
mod args;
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
mod script;
mod served;
mod sessions;
mod signals;
mod situation;
mod skills;
mod speed;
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

/// The process's environment, read in one place (R18: the CLI alone reads the process's inputs). Only [`launch::enter`]
/// takes it, once, and every read after it is answered from what it returns.
#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place the CLI reads the environment; every other module gets it as a function"
)]
fn process_vars() -> Vec<(OsString, OsString)> {
    std::env::vars_os().collect()
}

/// The current directory, read in one place like the environment: every other module gets it as a function.
fn here() -> io::Result<PathBuf> {
    std::env::current_dir()
}

/// Whether a person is at a terminal, read in one place like the environment: `tongs` typed alone is the chat only there.
fn attached() -> Attached {
    if chat::is_terminal() {
        Attached::Terminal
    } else {
        Attached::Elsewhere
    }
}

/// Whether standard output is a terminal, read in one place like the environment: the text a run writes there is written
/// out for a person's screen and left exactly as it is for a script.
fn stdout() -> Stdout {
    if io::stdout().is_terminal() {
        Stdout::Terminal
    } else {
        Stdout::Elsewhere
    }
}

/// This process's name in session lock files, made once from its pid and the operating system's randomness: the pid and
/// the random source are process inputs, read here and nowhere else (R18).
fn holder() -> Result<Holder, Failure> {
    Holder::random(std::process::id()).map_err(Failure::Ids)
}

/// Takes the environment in, reads the arguments, runs the command and turns its end into an exit code.
fn main() -> ExitCode {
    // `args_os`, unlike `args`, cannot panic on a non-UTF-8 argument.
    let argv: Vec<OsString> = std::env::args_os().collect();
    let arguments: Vec<OsString> = argv.iter().skip(1).cloned().collect();
    let (mut out, mut err) = (io::stdout().lock(), io::stderr().lock());
    // First thing, before any thread: the environment leaves this process's own block (`launch`).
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
            ),
            &mut out,
            &mut err,
        ),
        Err(failure) => app::refuse(&failure, &mut err),
    };
    ExitCode::from(exit.code())
}
