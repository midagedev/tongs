//! Starting a checker: one command, through the same launcher and under the same sandbox and environment as a `shell`
//! call, with its own short limits. What comes back is a named outcome; nothing here fails the write that was made.

use std::io;
use std::path::Path;

use tokio_util::sync::CancellationToken;

use super::record::SkipWhy;
use crate::tools::cx::ToolCx;
use crate::tools::error::ToolError;
use crate::tools::seam::Millis;
use crate::tools::shell::Ended;
use crate::tools::shell::{ExecEnv, ExecError, ExecRequest, launch};
use crate::tools::support::blocking;

// PIN(2026-12-12): design values of a checker's limits: two seconds is some thirty times a `node --check` start and the
// longest a person waits behind a write for a verdict [u]; 8 KiB holds a syntax error and its banner many times over
// and bounds what a runaway checker can make the process hold.
/// How long a checker may run before it is ended.
pub(crate) const TIMEOUT: Millis = Millis::new(2_000);
/// The most output bytes of a checker that are kept.
pub(crate) const OUTPUT_BYTES: usize = 8 * 1024;

/// What a checker did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ran {
    /// It exited with `code`, having written `output`.
    Exited { code: i32, output: String },
    /// It did not run to an exit that says anything about the file.
    Skipped(SkipWhy),
}

/// Runs `argv` in the work folder and reads it to its end.
pub(crate) async fn run(cx: &ToolCx, argv: Vec<String>, cancel: &CancellationToken) -> Ran {
    let Ok(confine) = cx.shell().sandbox.confine(&cx.work().writable_roots()) else {
        return Ran::Skipped(SkipWhy::SandboxRefused);
    };
    let work = cx.work().clone();
    let cwd = match blocking(cancel, move |_| Ok(work.resolve("."))).await {
        Ok(Ok(cwd)) => cwd,
        Ok(Err(_)) | Err(ToolError::WorkerLost) => return Ran::Skipped(SkipWhy::Failed),
        Err(_) => return Ran::Skipped(SkipWhy::Cancelled),
    };
    let request = ExecRequest {
        argv,
        cwd,
        env: ExecEnv::Only(cx.shell().env.clone()),
        confine,
    };
    match launch(cx, &request, cancel, TIMEOUT, OUTPUT_BYTES).await {
        Ok((done, captured)) => match done.ended {
            Ended::Exited { code } => {
                let mut output = captured.head;
                output.push_str(&captured.tail);
                Ran::Exited { code, output }
            }
            Ended::TimedOut => Ran::Skipped(SkipWhy::TimedOut),
            Ended::Cancelled => Ran::Skipped(SkipWhy::Cancelled),
            Ended::Signaled { .. } => Ran::Skipped(SkipWhy::Failed),
        },
        Err(ToolError::Exec(ExecError::Spawn {
            kind: io::ErrorKind::NotFound,
            ..
        })) => Ran::Skipped(SkipWhy::Absent),
        Err(ToolError::Exec(ExecError::Sandbox(_))) => Ran::Skipped(SkipWhy::SandboxRefused),
        Err(ToolError::Cancelled { .. }) => Ran::Skipped(SkipWhy::Cancelled),
        Err(_) => Ran::Skipped(SkipWhy::Failed),
    }
}

/// The session's temp folder, where a script written out for a parser goes: only a session whose sandbox is enforced
/// has one.
pub(crate) fn temp_dir(cx: &ToolCx) -> Option<std::path::PathBuf> {
    cx.shell()
        .sandbox
        .confine(&cx.work().writable_roots())
        .ok()
        .and_then(|confine| confine.temp().map(Path::to_path_buf))
}
