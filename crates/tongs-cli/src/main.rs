//! The `tongs` command.
//!
//! This is the scaffold: it answers `--version` and refuses every other invocation by name. The commands of design
//! §11.2 arrive with the milestones that need them. Exit codes come from one enum, [`CliError`], and follow
//! `sysexits.h`: 64 for a command line the program does not accept, 74 when it cannot write its answer.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::process::ExitCode;

/// The version line `--version` prints, built from this crate's version at compile time.
const VERSION_LINE: &str = concat!("tongs ", env!("CARGO_PKG_VERSION"));

/// Why the command did not do what the command line asked; each variant has its own exit code.
#[derive(Debug)]
enum CliError {
    /// No argument was given; the scaffold has no default command.
    NoCommand,
    /// The first argument is not `--version`. Holds the argument as written, lossily, for the message.
    UnknownArgument(String),
    /// More than one argument was given; the scaffold accepts exactly one.
    TooManyArguments { count: usize },
    /// Writing the answer to standard output failed.
    Output(io::Error),
}

impl CliError {
    /// The name a script can match on, printed after `tongs: refused:`.
    fn name(&self) -> &'static str {
        match self {
            Self::NoCommand => "no_command",
            Self::UnknownArgument(_) => "unknown_argument",
            Self::TooManyArguments { .. } => "too_many_arguments",
            Self::Output(_) => "output_failed",
        }
    }

    /// The process exit code of this refusal (`sysexits.h`: `EX_USAGE` 64, `EX_IOERR` 74).
    fn exit_code(&self) -> ExitCode {
        match self {
            Self::NoCommand | Self::UnknownArgument(_) | Self::TooManyArguments { .. } => {
                ExitCode::from(64)
            }
            Self::Output(_) => ExitCode::from(74),
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCommand => write!(
                f,
                "no argument given; the only argument this build accepts is --version"
            ),
            Self::UnknownArgument(arg) => {
                write!(
                    f,
                    "argument {arg:?} is not accepted; the only argument this build accepts is --version"
                )
            }
            Self::TooManyArguments { count } => {
                write!(
                    f,
                    "{count} arguments given; this build accepts exactly one, --version"
                )
            }
            Self::Output(source) => write!(f, "cannot write to standard output: {source}"),
        }
    }
}

impl std::error::Error for CliError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Output(source) => Some(source),
            Self::NoCommand | Self::UnknownArgument(_) | Self::TooManyArguments { .. } => None,
        }
    }
}

/// Runs the command on its arguments (without the program name), writing the answer to `out`.
fn run(args: &[OsString], out: &mut impl Write) -> Result<(), CliError> {
    match args {
        [] => Err(CliError::NoCommand),
        [arg] if arg == "--version" => writeln!(out, "{VERSION_LINE}").map_err(CliError::Output),
        [arg] => Err(CliError::UnknownArgument(
            arg.to_string_lossy().into_owned(),
        )),
        more => Err(CliError::TooManyArguments { count: more.len() }),
    }
}

/// Reads the arguments, runs, and turns the outcome into an exit code and, on a refusal, one line on standard error.
fn main() -> ExitCode {
    // R18: the CLI alone reads the process's inputs. `args_os`, unlike `args`, cannot panic on a non-UTF-8 argument.
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match run(&args, &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(refusal) => {
            // R4 reason: if standard error itself is closed there is nowhere to report that; the exit code still says
            // what failed, so the write result is dropped on purpose.
            writeln!(
                io::stderr().lock(),
                "tongs: refused: {}: {refusal}",
                refusal.name()
            )
            .ok();
            refusal.exit_code()
        }
    }
}
