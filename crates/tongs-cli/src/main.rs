//! The `tongs` command (design §11.2): `tongs chat`, a session talked to in this terminal, and `tongs run --endpoint URL
//! --script FILE`, one outcome line a model turn.
//!
//! The crate is a thin skin on `tongs-core`: [`args`] reads the command line from one table that also writes `--help`
//! ([`help`]); [`script`] reads a script; [`app`] builds the harness and [`player`] runs the script on it, writing the
//! outcome lines ([`lines`]) and, on request, the text and the event log ([`eventlog`]); [`chat`] runs the terminal
//! chat; [`config`] reads the config file and combines it with the flags and the environment into the settings both
//! commands run with; [`failure`] is the one enum every refusal is, and [`exit`] the one enum of exit codes; [`printed`]
//! is how a path from a journal or the disk is written in a line or in a command.

#![forbid(unsafe_code)]

mod app;
mod args;
mod chat;
mod config;
mod eventlog;
mod exit;
mod failure;
mod help;
mod lines;
mod player;
mod printed;
mod script;
mod sessions;
mod state_dir;

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

/// The environment, read in one place (R18: the CLI alone reads the process's inputs).
#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place the CLI reads the environment; every other module gets it as a function"
)]
fn var(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// The current directory, read in one place like the environment: every other module gets it as a function.
fn here() -> io::Result<PathBuf> {
    std::env::current_dir()
}

/// Reads the arguments, runs the command and turns its end into an exit code.
fn main() -> ExitCode {
    // `args_os`, unlike `args`, cannot panic on a non-UTF-8 argument.
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    let exit = app::execute(
        &arguments,
        &var,
        &here,
        state_dir::Os::host(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
    ExitCode::from(exit.code())
}
