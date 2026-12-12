//! What the file tools and `shell` share: typed argument parsing, a blocking section a token and a drop can stop, and
//! the mapping of an operating-system error to a named one (R26).

use std::fmt;
use std::io;

use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use super::error::ToolError;
use super::name::ToolName;
use crate::workfolder::beneath::link_in_the_way;
use crate::workfolder::{WorkFolderError, WorkPath};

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
    let joined = tokio::task::spawn_blocking(move || work(&stop)).await;
    guard.disarm();
    joined.unwrap_or(Err(ToolError::WorkerLost))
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
