use std::fs::File;
use std::io;

use thiserror::Error;

use super::sandbox::{Confine, SandboxError};
use crate::tools::cx::{HeldEnv, ShellEnv};
use crate::tools::seam::BoxFuture;
use crate::workfolder::WorkPath;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecRequest {
    pub argv: Vec<String>,
    pub cwd: WorkPath,
    pub env: ExecEnv,
    pub confine: Confine,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecEnv {
    Only(ShellEnv),
    Inherited,
    Held(HeldEnv),
}

impl From<ShellEnv> for ExecEnv {
    fn from(env: ShellEnv) -> Self {
        Self::Only(env)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReport {
    Code(i32),
    Signal(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndOutcome {
    Signalled,
    AlreadyExited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputEnd {
    Closed,
    HeldOpen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftBehind {
    Nothing,
    Running,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Output(Vec<u8>),
    Exited {
        exit: ExitReport,
        output: OutputEnd,
        left: LeftBehind,
    },
}

pub trait RunningCommand: Send {
    fn next(&mut self) -> BoxFuture<'_, Result<Event, ExecError>>;

    fn end(&mut self) -> BoxFuture<'_, Result<EndOutcome, ExecError>>;

    fn keep_left(&mut self) {}

    fn group(&self) -> Option<u32> {
        None
    }
}

pub trait Executor: Send + Sync {
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>>;

    fn spawn_kept<'a>(
        &'a self,
        _request: &'a ExecRequest,
        _log: File,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        Box::pin(std::future::ready(Err(ExecError::Unsupported {
            platform: "this host",
            what: "its executor cannot start a job that outlives tongs",
        })))
    }
}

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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ExecError {
    #[error(
        "no_executor: this toolset has no command executor — configure an Executor with Toolset::new or ToolCx::new to run commands"
    )]
    NoExecutor,
    #[error(
        "unsupported: commands cannot run on {platform} yet ({what}) — use a host executor that can"
    )]
    Unsupported {
        platform: &'static str,
        what: &'static str,
    },
    #[error("empty_command: the request names no program — send a command")]
    EmptyCommand,
    #[error(
        "spawn_failed: {program} could not be started ({kind}) — check that it exists and may be run"
    )]
    Spawn {
        program: String,
        kind: io::ErrorKind,
    },
    #[error("exec_io: {op} failed ({kind}) — try the command again")]
    Io {
        op: &'static str,
        kind: io::ErrorKind,
    },
    #[error("exec_finished: the command already ended — start it again if it must run again")]
    Finished,
    #[error("{0}")]
    Sandbox(SandboxError),
}

impl ExecError {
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
