use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Engine, SandboxError, Unavailable, WorkConfinement, seatbelt};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

const APPLY_REFUSED: i32 = 71;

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
    let profile = seatbelt::profile(&roots, temp.as_deref(), work.kept(), work.frozen())?;
    let mut line = vec![
        SANDBOX_EXEC.to_owned(),
        "-p".to_owned(),
        profile,
        "--".to_owned(),
    ];
    line.extend(argv.iter().map(ToOwned::to_owned));
    Ok(line)
}

fn resolve(folder: &Path) -> Result<PathBuf, SandboxError> {
    std::fs::canonicalize(folder).map_err(|error| SandboxError::Apply {
        op: "resolve a writable folder",
        kind: error.kind(),
    })
}
