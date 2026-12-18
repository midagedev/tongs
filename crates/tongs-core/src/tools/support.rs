use std::any::Any;
use std::fmt;
use std::fs::File;
use std::io;

use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use super::error::ToolError;
use super::name::ToolName;
use crate::workfolder::beneath::link_in_the_way;
use crate::workfolder::{Opened, Special, WorkFolderError, WorkPath};

pub(crate) fn push_fmt(out: &mut String, args: fmt::Arguments<'_>) {
    fmt::write(out, args).ok();
}

pub(crate) fn parse_args<T: DeserializeOwned>(
    tool: &ToolName,
    arguments: &str,
) -> Result<T, ToolError> {
    serde_json::from_str(arguments).map_err(|error| ToolError::BadArguments {
        tool: tool.to_string(),
        detail: error.to_string(),
    })
}

#[derive(Clone, Debug)]
pub(crate) struct Stop(CancellationToken);

impl Stop {
    pub(crate) fn check(&self) -> Result<(), ToolError> {
        if self.0.is_cancelled() {
            Err(ToolError::Cancelled { partial: None })
        } else {
            Ok(())
        }
    }
}

#[inline(never)]
fn spawn_blocking_erased(work: Box<dyn FnOnce() + Send + 'static>) {
    drop(tokio::task::spawn_blocking(work));
}

pub(crate) async fn blocking<T, F>(cancel: &CancellationToken, work: F) -> Result<T, ToolError>
where
    T: Send + 'static,
    F: FnOnce(&Stop) -> Result<T, ToolError> + Send + 'static,
{
    let erased = blocking_erased(
        cancel,
        Box::new(move |stop: &Stop| work(stop).map(|value| Box::new(value) as Box<dyn Any + Send>)),
    )
    .await?;
    // WHY: the box holds the `T` the closure above made; a different type cannot reach here.
    erased
        .downcast::<T>()
        .map(|value| *value)
        .map_err(|_other| ToolError::WorkerLost)
}

type ErasedWork = Box<dyn FnOnce(&Stop) -> Result<Box<dyn Any + Send>, ToolError> + Send + 'static>;

// WHY: one task body for every tool, so the token, the channel and the wait are not compiled once per result type
// (docs/size.md).
async fn blocking_erased(
    cancel: &CancellationToken,
    work: ErasedWork,
) -> Result<Box<dyn Any + Send>, ToolError> {
    let token = cancel.child_token();
    let guard = token.clone().drop_guard();
    let stop = Stop(token);
    let (tx, rx) = tokio::sync::oneshot::channel();
    spawn_blocking_erased(Box::new(move || {
        // WHY: the caller dropped its future and cancelled `stop`, so no receiver waits for the result.
        tx.send(work(&stop)).ok();
    }));
    let joined = rx.await;
    guard.disarm();
    joined.unwrap_or(Err(ToolError::WorkerLost))
}

pub(crate) fn regular(opened: Opened, path: &WorkPath) -> Result<(File, u64), ToolError> {
    match opened {
        Opened::File { file, len } => Ok((file, len)),
        Opened::Dir => Err(ToolError::NotAFile {
            path: path.shown().to_owned(),
        }),
        Opened::Special(what) => Err(special_file(path, what)),
    }
}

pub(crate) fn special_file(path: &WorkPath, what: Special) -> ToolError {
    ToolError::SpecialFile {
        path: path.shown().to_owned(),
        what,
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non_exhaustive enum"
)]
pub(crate) fn io_error(op: &'static str, path: &WorkPath, error: &io::Error) -> ToolError {
    let shown = path.shown().to_owned();
    if link_in_the_way(error) {
        return ToolError::WorkFolder(WorkFolderError::Changed {
            requested: path.requested().to_owned(),
        });
    }
    match error.kind() {
        io::ErrorKind::NotFound => ToolError::NotFound { path: shown },
        io::ErrorKind::AlreadyExists => ToolError::AlreadyExists { path: shown },
        io::ErrorKind::NotADirectory => ToolError::NotADirectory { path: shown },
        io::ErrorKind::IsADirectory => ToolError::NotAFile { path: shown },
        kind => ToolError::Io {
            op,
            path: shown,
            kind,
        },
    }
}
