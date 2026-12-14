//! What the file tools and `shell` share: typed argument parsing, a blocking section a token and a drop can stop, and
//! the mapping of an operating-system error to a named one (R26).

use std::fmt;
use std::fs::File;
use std::io;

use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use super::error::ToolError;
use super::name::ToolName;
use crate::workfolder::beneath::link_in_the_way;
use crate::workfolder::{Opened, Special, WorkFolderError, WorkPath};

/// Appends formatted text to `out`. Writing to a `String` cannot fail, so the `Result` carries nothing.
pub(crate) fn push_fmt(out: &mut String, args: fmt::Arguments<'_>) {
    fmt::write(out, args).ok();
}

/// Reads `arguments` into the typed struct of `tool`. The schema check has already run in the registry; this is the
/// tool's own read, whose `deny_unknown_fields` and field types are the second line.
pub(crate) fn parse_args<T: DeserializeOwned>(
    tool: &ToolName,
    arguments: &str,
) -> Result<T, ToolError> {
    serde_json::from_str(arguments).map_err(|error| ToolError::BadArguments {
        tool: tool.to_string(),
        detail: error.to_string(),
    })
}

/// A flag a blocking section reads at its safe points. It is set by the call's token and, if the call's future is
/// dropped, by the guard that drop runs.
#[derive(Clone, Debug)]
pub(crate) struct Stop(CancellationToken);

impl Stop {
    /// `Err(Cancelled)` once the token fired or the future was dropped.
    pub(crate) fn check(&self) -> Result<(), ToolError> {
        if self.0.is_cancelled() {
            Err(ToolError::Cancelled { partial: None })
        } else {
            Ok(())
        }
    }
}

/// Spawns a type-erased closure on the blocking pool so every [`blocking`] call shares one tokio task harness.
#[inline(never)]
pub(crate) fn spawn_blocking_erased(work: Box<dyn FnOnce() + Send + 'static>) {
    drop(tokio::task::spawn_blocking(work));
}

/// Runs `work` on a blocking thread (R19: no `std::fs` on the async runtime) and waits for it.
///
/// `work` gets a [`Stop`]. When `cancel` fires it stops at its next check and returns `Cancelled`; when this future is
/// dropped the same flag is set, so a read-only walk ends within a step of the drop. A thread cannot be killed: a
/// step that is already running (one `rename`) completes, which is why each tool names its non-withdrawable step.
pub(crate) async fn blocking<T, F>(cancel: &CancellationToken, work: F) -> Result<T, ToolError>
where
    T: Send + 'static,
    F: FnOnce(&Stop) -> Result<T, ToolError> + Send + 'static,
{
    let token = cancel.child_token();
    let guard = token.clone().drop_guard();
    let stop = Stop(token);
    let (tx, rx) = tokio::sync::oneshot::channel();
    spawn_blocking_erased(Box::new(move || {
        // R4 reason: the caller dropped its future and cancelled `stop`, so no receiver waits for the result.
        tx.send(work(&stop)).ok();
    }));
    let joined = rx.await;
    guard.disarm();
    joined.unwrap_or(Err(ToolError::WorkerLost))
}

/// The regular file `opened` is, with its length, or the named refusal for what it is instead: a directory is
/// [`ToolError::NotAFile`], a named pipe, a socket or a device is [`ToolError::SpecialFile`]. The one place a tool turns
/// what [`WorkPath::open_file`] found into a file it may read, so none reads from a thing the open did not vouch for.
pub(crate) fn regular(opened: Opened, path: &WorkPath) -> Result<(File, u64), ToolError> {
    match opened {
        Opened::File { file, len } => Ok((file, len)),
        Opened::Dir => Err(ToolError::NotAFile {
            path: path.shown().to_owned(),
        }),
        Opened::Special(what) => Err(special_file(path, what)),
    }
}

/// The refusal of `path`, which is a pipe, socket or device of the kind `what`.
pub(crate) fn special_file(path: &WorkPath, what: Special) -> ToolError {
    ToolError::SpecialFile {
        path: path.shown().to_owned(),
        what,
    }
}

/// The named error for a failed file-system call on `path`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non_exhaustive enum"
)]
pub(crate) fn io_error(op: &'static str, path: &WorkPath, error: &io::Error) -> ToolError {
    let shown = path.shown().to_owned();
    // A link where the plan found a directory or a file: the path leads somewhere else than it did.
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
