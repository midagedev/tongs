//! macOS: `/usr/bin/sandbox-exec` with the deny-default profile of [`super::seatbelt`]. `sandbox-exec` applies the
//! profile and executes the command in the same process, so the process group the host kills is the command's.
//!
//! Nothing here is `unsafe`. This module compiles only on macOS; its profile text is tested on every platform in
//! `seatbelt`, and its behaviour is the macOS CI job's.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Engine, SandboxError, Unavailable, WorkConfinement, seatbelt};

/// Where the system keeps it. A tool a user installed elsewhere is not the system's.
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// `sandbox-exec`'s exit status when the profile cannot be applied: tongs already runs inside a sandbox (measured:
/// `sandbox_apply: Operation not permitted`).
const APPLY_REFUSED: i32 = 71;

/// Asks this Mac: runs `sandbox-exec` once on a profile that allows everything. A missing tool and a refusal to apply
/// (the host is inside a sandbox) are told apart.
pub(super) fn detect() -> Result<Engine, Unavailable> {
    let output = Command::new(SANDBOX_EXEC)
        .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Unavailable::NoSandboxExec
            } else {
                Unavailable::Blocked {
                    op: "run sandbox-exec",
                    kind: error.kind(),
                }
            }
        })?;
    match output.status.code() {
        Some(0) => Ok(Engine::Seatbelt),
        Some(APPLY_REFUSED) => Err(Unavailable::Nested),
        Some(_) | None => Err(Unavailable::Blocked {
            op: "apply a profile with sandbox-exec",
            kind: io::ErrorKind::Other,
        }),
    }
}

/// The command line that runs `argv` under the profile for `work`: the folders are resolved to their real paths first
/// (`/tmp` is `/private/tmp`, and the profile matches real paths). The kept places are not resolved again: the work
/// folder placed them when the chat started, links followed, and a config file that does not exist yet (a command must
/// not create it) has no real path to resolve.
///
/// # Errors
///
/// [`SandboxError::Apply`] when a folder cannot be resolved or written into the profile.
pub(super) fn wrap(work: &WorkConfinement, argv: &[String]) -> Result<Vec<String>, SandboxError> {
    let mut folders: Vec<PathBuf> = Vec::new();
    for folder in work.roots() {
        folders.push(resolve(folder)?);
    }
    let temp = work.temp().map(resolve).transpose()?;
    let roots: Vec<seatbelt::Root<'_>> = folders
        .iter()
        .map(|path| seatbelt::Root {
            path,
            has_git: std::fs::symlink_metadata(path.join(".git")).is_ok_and(|m| m.is_dir()),
        })
        .collect();
    let profile = seatbelt::profile(&roots, temp.as_deref(), work.kept())?;
    let mut line = vec![
        SANDBOX_EXEC.to_owned(),
        "-p".to_owned(),
        profile,
        "--".to_owned(),
    ];
    line.extend(argv.iter().map(ToOwned::to_owned));
    Ok(line)
}

/// `folder` with its symlinks resolved.
fn resolve(folder: &Path) -> Result<PathBuf, SandboxError> {
    std::fs::canonicalize(folder).map_err(|error| SandboxError::Apply {
        op: "resolve a writable folder",
        kind: error.kind(),
    })
}
