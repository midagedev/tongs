//! The executor seat: where a command runs (design §7.4). v0 ships `LocalExecutor`; a client's terminal or a VM guest
//! are later executors, and none changes a tool's schema, so none moves the prefix. Whether a command is held to the
//! work folder is the request's `confine`, because it is a fact of the call and not of the seat.

use std::io;

use thiserror::Error;

use super::sandbox::{Confine, SandboxError};
use crate::tools::cx::{HeldEnv, ShellEnv};
use crate::tools::seam::BoxFuture;
use crate::workfolder::WorkPath;

/// What to start: the program and its arguments, where, and with exactly which environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecRequest {
    /// The program, then its arguments.
    pub argv: Vec<String>,
    /// The directory it starts in, already under a granted root.
    pub cwd: WorkPath,
    /// The environment it gets.
    pub env: ExecEnv,
    /// What holds it to the places it may write: nothing, or the session's sandbox.
    pub confine: Confine,
}

/// The environment a started command gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecEnv {
    /// Exactly these variables: the child's own environment is cleared first (the model's calls get the host's
    /// allow-list so).
    Only(ShellEnv),
    /// The environment of the process that starts it, whole (the lines a person types get what the chat was started
    /// with, for a host that did not hand its environment over).
    Inherited,
    /// Exactly these variables, as bytes, the child's own cleared first: the person's environment, held by a host that
    /// keeps it out of its own process ([`crate::tools::PersonEnv::Held`]).
    Held(HeldEnv),
}

impl From<ShellEnv> for ExecEnv {
    fn from(env: ShellEnv) -> Self {
        Self::Only(env)
    }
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
///
/// # Which exit wins
///
/// The winner is named by one look: whether the main process had exited at the moment `end` looked (`try_wait`, before
/// anything is signalled). An exit before that look is the command's own. An exit after it is the end's, however it
/// came: killed by the signal, or by itself a moment before the signal landed. Once a signal is sent the two cannot be
/// told apart, so the end does not try; the exit report still holds the status the process really had.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndOutcome {
    /// The main process was still running at the look. The group was ended (terminate, then kill after the grace
    /// period), and the exit that follows is the end's, whatever status the process had when it went.
    Signalled,
    /// The main process had already exited at the look, so nothing was signalled to it. The group is ended with it,
    /// and the exit that follows is the command's own, whatever the caller asked for.
    AlreadyExited,
}

/// How a command's output ended: whether what the command wrote is all there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputEnd {
    /// Every writer closed the output, and everything written was read.
    Closed,
    /// Reading stopped before the output ended, while a process outside the command's group (one that left it, as a
    /// daemon does) still held it open: either nothing was left to read and the wait for the end ran out, or the budget
    /// of bytes read after the exit was spent. What that process writes later is not read, so the output may be
    /// incomplete.
    HeldOpen,
}

/// What the main process left in its process group when it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftBehind {
    /// Nothing that still ran: the main process was the last of its group, or what it started had ended, or had left
    /// the group before (a daemon that called `setsid`), which is the command's no more and is not seen here.
    Nothing,
    /// A process the command started was still in the group, and the executor ended the group with the command. So
    /// a job the command put in its background (`… &`) did not go on past the call: one that reports the command
    /// says so, or its reader takes the exit code for the job having run.
    Running,
}

/// One thing a running command reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Bytes the command wrote, stdout and stderr in the order they arrived.
    Output(Vec<u8>),
    /// The main process ended and its output was read as far as it is read ([`OutputEnd`]). Nothing follows. By then
    /// the whole process group is ended too, so a command that was reported as over leaves nothing of its own running;
    /// `left` says whether there was anything to end.
    Exited {
        /// How the main process ended.
        exit: ExitReport,
        /// How the output ended: read to its end, or cut while something outside the group still held it.
        output: OutputEnd,
        /// Whether a process the command started was still in the group, and so was ended with it ([`LeftBehind`]).
        left: LeftBehind,
    },
}

/// A command that was started. Dropping it ends the whole process group it runs in.
///
/// Once [`end`](Self::end) has returned, or the main process has exited on its own, [`next`](Self::next) gives what
/// is left of the output and then the exit within a bounded time. What the command had already written is always read,
/// however late `next` is asked, up to a budget of bytes that no command that exited can exceed; an implementation
/// waits for the output to end only for a fixed time after the main process ended, then closes it whatever still
/// writes to it, and says so in the exit ([`OutputEnd::HeldOpen`]). A caller that has asked a command to end relies on
/// that and sets no second deadline.
pub trait RunningCommand: Send {
    /// The next output, or the exit once the process ended and its output is drained. The exit says whether a process
    /// the command started was still in the group and was ended with it ([`Event::Exited`]'s `left`).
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
    /// [`ExecError::NoExecutor`] when the toolset has no command executor, [`ExecError::Unsupported`] where the
    /// executor cannot run here, [`ExecError::Spawn`] when the program cannot be started, [`ExecError::Io`] for a
    /// failure setting it up.
    ///
    /// # Cancel safety
    ///
    /// Dropped before it resolves, nothing is left running.
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>>;
}

/// An [`Executor`] for hosts whose toolset runs no shell commands: every spawn refuses with
/// [`ExecError::NoExecutor`] without touching the operating system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoExecutor;

impl Executor for NoExecutor {
    fn spawn<'a>(
        &'a self,
        _request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        Box::pin(std::future::ready(Err(ExecError::NoExecutor)))
    }
}

/// Why a command could not be run.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ExecError {
    /// The toolset was constructed without a command executor ([`NoExecutor`]).
    #[error(
        "no_executor: this toolset has no command executor — configure an Executor with Toolset::new or ToolCx::new to run commands"
    )]
    NoExecutor,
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
    /// The sandbox refused the command or could not be set up for it: nothing was started.
    #[error("{0}")]
    Sandbox(SandboxError),
}

impl ExecError {
    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NoExecutor => "no_executor",
            Self::Unsupported { .. } => "unsupported",
            Self::EmptyCommand => "empty_command",
            Self::Spawn { .. } => "spawn_failed",
            Self::Io { .. } => "exec_io",
            Self::Finished => "exec_finished",
            Self::Sandbox(error) => error.name(),
        }
    }

    /// The text the model reads.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::NoExecutor => {
                format!(
                    "{name}: no command executor is available in this session; use the other tools instead."
                )
            }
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
            Self::Sandbox(error) => error.for_model(),
        }
    }
}
