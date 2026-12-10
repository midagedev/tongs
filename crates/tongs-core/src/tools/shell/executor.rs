//! The executor seat: where a command runs (design §7.4). v0 ships `LocalExecutor`; a client's terminal, a VM guest,
//! Seatbelt or bubblewrap are later executors, and none changes a tool's schema, so none moves the prefix.

use std::io;

use thiserror::Error;

use crate::tools::cx::ShellEnv;
use crate::tools::seam::BoxFuture;
use crate::workfolder::WorkPath;

/// What to start: the program and its arguments, where, and with exactly which environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecRequest {
    /// The program, then its arguments.
    pub argv: Vec<String>,
    /// The directory it starts in, already under a granted root.
    pub cwd: WorkPath,
    /// The variables it gets; the child's own environment is cleared first.
    pub env: ShellEnv,
}

/// How the main process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReport {
    /// It exited with this code.
    Code(i32),
    /// A signal ended it (on Unix; the number is the signal's).
    Signal(i32),
}

/// What [`RunningCommand::end`] found when it was called, and so what the exit that [`RunningCommand::next`] reports
/// afterwards is: the end's, or the command's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndOutcome {
    /// The main process was still running. The group was ended (terminate, then kill after the grace period), and the
    /// exit that follows is what that end made of the process.
    Signalled,
    /// The main process had already exited when `end` was called, so nothing was signalled to it. The group is ended
    /// with it, and the exit that follows is the command's own, whatever the caller asked for.
    AlreadyExited,
}

/// One thing a running command reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Bytes the command wrote, stdout and stderr in the order they arrived.
    Output(Vec<u8>),
    /// The main process ended and its output is read to the end. Nothing follows. By then the whole process group is
    /// ended too, so a command that was reported as over leaves nothing of its own running.
    Exited(ExitReport),
}

/// A command that was started. Dropping it ends the whole process group it runs in.
///
/// Once [`end`](Self::end) has returned, or the main process has exited on its own, [`next`](Self::next) gives what
/// is left of the output and then the exit within a bounded time: an implementation stops waiting for the output a
/// fixed time after the main process ended and closes it, whatever still writes to it. A caller that has asked a
/// command to end relies on that and sets no second deadline.
pub trait RunningCommand: Send {
    /// The next output, or the exit once the process ended and its output is drained.
    ///
    /// # Errors
    ///
    /// [`ExecError::Io`] when the output cannot be read; [`ExecError::Finished`] when called after the exit.
    ///
    /// # Cancel safety
    ///
    /// Dropped before it resolves, no output byte is lost: the next call returns it.
    fn next(&mut self) -> BoxFuture<'_, Result<Event, ExecError>>;

    /// Ends the whole process group: terminate, then kill after the executor's grace period. Output written meanwhile
    /// is still delivered by [`next`](Self::next), then the exit. The result says whether the main process was still
    /// running (the exit is then the end's) or had exited before (the exit is its own and the end changed nothing).
    ///
    /// # Errors
    ///
    /// [`ExecError::Io`] when a signal could not be sent.
    ///
    /// # Cancel safety
    ///
    /// Dropped part way, the group may have been sent terminate and the command is otherwise as it was: the next
    /// [`next`](Self::next) or `end` carries on from there, and dropping the command itself kills the group.
    fn end(&mut self) -> BoxFuture<'_, Result<EndOutcome, ExecError>>;
}

/// The seat that starts commands.
pub trait Executor: Send + Sync {
    /// Starts `request` in its own process group, stdin closed.
    ///
    /// # Errors
    ///
    /// [`ExecError::Unsupported`] where the executor cannot run here, [`ExecError::Spawn`] when the program cannot be
    /// started, [`ExecError::Io`] for a failure setting it up.
    ///
    /// # Cancel safety
    ///
    /// Dropped before it resolves, nothing is left running.
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>>;
}

/// Why a command could not be run.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ExecError {
    /// This executor cannot run commands on this platform.
    #[error(
        "unsupported: commands cannot run on {platform} yet ({what}) — use a host executor that can"
    )]
    Unsupported {
        /// The platform.
        platform: &'static str,
        /// What is missing.
        what: &'static str,
    },
    /// The request has no program.
    #[error("empty_command: the request names no program — send a command")]
    EmptyCommand,
    /// The program could not be started.
    #[error(
        "spawn_failed: {program} could not be started ({kind}) — check that it exists and may be run"
    )]
    Spawn {
        /// The program as requested.
        program: String,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
    /// A call on the process or its pipe failed.
    #[error("exec_io: {op} failed ({kind}) — try the command again")]
    Io {
        /// What was being done.
        op: &'static str,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
    /// The command's exit was already delivered.
    #[error("exec_finished: the command already ended — start it again if it must run again")]
    Finished,
}

impl ExecError {
    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unsupported { .. } => "unsupported",
            Self::EmptyCommand => "empty_command",
            Self::Spawn { .. } => "spawn_failed",
            Self::Io { .. } => "exec_io",
            Self::Finished => "exec_finished",
        }
    }

    /// The text the model reads.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::Unsupported { platform, .. } => {
                format!("{name}: commands cannot run on {platform}; use the file tools instead.")
            }
            Self::EmptyCommand => format!("{name}: there was no command to run; send a command."),
            Self::Spawn { program, kind } => {
                format!(
                    "{name}: {program} could not be started ({kind}); check that the program exists."
                )
            }
            Self::Io { op, kind } => {
                format!("{name}: {op} failed ({kind}); try the command again.")
            }
            Self::Finished => format!("{name}: the command had already ended."),
        }
    }
}
