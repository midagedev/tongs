//! The chat's sandbox: the level the person asked for (`--sandbox`, the file's `sandbox`), what this machine can enforce,
//! the places of tongs's own in the work folder, and the session's temp folder, settled once before the tools are made.
//! The rule is `tongs_core::tools::SandboxState`'s; this owner reads the person's word, makes the temp folder the confined
//! commands write in and removes it when the chat ends, and says the states that need saying on the start line.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tongs_core::tools::{Kept, Probe, Protected, SandboxChoice, SandboxState};
use tongs_tui::SandboxShown;

use crate::app::Env;
use crate::config::Resolved;
use crate::failure::Failure;

/// Where the session's temp folder goes when `$TMPDIR` names none.
const FALLBACK_BASE: &str = "/tmp";

/// How many names the temp folder is tried under before the chat gives up: a name is taken only by a process that
/// guessed it, so a second try is a fresh clock reading and a third is not expected.
const NAME_TRIES: u32 = 8;

/// What the sandbox of one chat is: the state its `shell` commands run under, the row the start line says about it, and
/// the temp folder that goes with it, removed when this value is dropped.
#[derive(Debug)]
pub(crate) struct Held {
    state: SandboxState,
    row: Option<String>,
    _temp: Option<TempFolder>,
}

impl Held {
    /// The sandbox of a chat with the tools given or not (`no_tools`: nothing runs a command, so nothing is asked of the
    /// machine and no folder is made), as the settings ask and this machine can do. `protected` names the places of the
    /// chat's work folder that a write asks about: its config file and its state directory, when they lie in it, are the
    /// places the sandbox keeps from a command (on Linux that is the named `sandbox_protected_inside_write_root`; on
    /// macOS the profile denies them).
    ///
    /// # Errors
    ///
    /// [`Failure::Sandbox`] for a flag word that is no level; [`Failure::SandboxTemp`] when the temp folder cannot be made.
    pub(crate) fn open(
        no_tools: bool,
        settings: &Resolved,
        env: Env<'_>,
        protected: &Protected,
    ) -> Result<Self, Failure> {
        if no_tools {
            return Ok(Self::of(SandboxState::Off, None));
        }
        Self::with(
            settings.sandbox_choice()?,
            &Probe::detect(),
            env,
            &Kept::of(protected),
        )
    }

    /// The sandbox of `choice` on a machine that answers `probe`, for a work folder that keeps `kept` places of tongs's
    /// own.
    ///
    /// # Errors
    ///
    /// [`Failure::SandboxTemp`] when the temp folder cannot be made.
    fn with(
        choice: SandboxChoice,
        probe: &Probe,
        env: Env<'_>,
        kept: &[Kept],
    ) -> Result<Self, Failure> {
        let temp = match SandboxState::resolve(choice, probe, None, kept) {
            SandboxState::Enforced { .. } => Some(TempFolder::make(&base_of(env))?),
            SandboxState::Off | SandboxState::NoSandbox(_) | SandboxState::Refused(_) => None,
        };
        let state =
            SandboxState::resolve(choice, probe, temp.as_ref().map(|t| t.path.clone()), kept);
        Ok(Self::of(state, temp))
    }

    fn of(state: SandboxState, temp: Option<TempFolder>) -> Self {
        let row = state.start_row();
        Self {
            state,
            row,
            _temp: temp,
        }
    }

    /// What the `shell` tool runs under.
    pub(crate) fn state(&self) -> SandboxState {
        self.state.clone()
    }

    /// The row the start line says: a sandbox the machine could not give, by name. None for a sandbox that works or was
    /// asked off.
    pub(crate) fn row(&self) -> Option<String> {
        self.row.clone()
    }

    /// What the status rule says: the same two states the start line says, by the same name, and nothing for a sandbox
    /// that works or was asked off.
    pub(crate) fn shown(&self) -> SandboxShown {
        match &self.state {
            SandboxState::NoSandbox(why) => SandboxShown::Unconfined {
                reason: why.name().to_owned(),
            },
            SandboxState::Refused(why) => SandboxShown::Refused {
                reason: why.name().to_owned(),
            },
            SandboxState::Off | SandboxState::Enforced { .. } => SandboxShown::Quiet,
        }
    }
}

/// The folder the session's temp folder is made in: `$TMPDIR` when it is an absolute path, else [`FALLBACK_BASE`]. A page's
/// browser profile is made here too when the session has no temp folder of its own.
pub(crate) fn base_of(env: Env<'_>) -> PathBuf {
    env("TMPDIR")
        .map(PathBuf::from)
        .filter(|base| base.is_absolute())
        .unwrap_or_else(|| PathBuf::from(FALLBACK_BASE))
}

/// A folder made for this chat, readable and writable by its user alone, removed when the value drops.
#[derive(Debug)]
struct TempFolder {
    /// The folder with its links resolved, as the sandbox's rules name places.
    path: PathBuf,
}

impl TempFolder {
    /// A new folder in `base`.
    ///
    /// # Errors
    ///
    /// [`Failure::SandboxTemp`] when `base` cannot be written, or every name tried was taken.
    fn make(base: &Path) -> Result<Self, Failure> {
        let failed = |error| Failure::SandboxTemp {
            error,
            base: base.to_path_buf(),
        };
        let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
        for attempt in 0..NAME_TRIES {
            let path = base.join(format!(
                "tongs-sandbox-{}-{}-{attempt}",
                std::process::id(),
                clock_nanos()
            ));
            match make_private(&path) {
                Ok(()) => {
                    let resolved = fs::canonicalize(&path).map_err(failed)?;
                    return Ok(Self { path: resolved });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = error,
                Err(error) => return Err(failed(error)),
            }
        }
        Err(failed(last))
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        // R4 reason: the folder holds only what the chat's commands left in their own temp space; one that cannot be removed
        // is left for the system's temp cleaning, and a drop has nobody to tell.
        fs::remove_dir_all(&self.path).ok();
    }
}

/// Makes `path`, failing when it exists, with no access for anyone but its owner.
fn make_private(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Nanoseconds since the epoch, for a name no other chat has: the clock before the epoch reads as 0 and the retry's
/// counter tells the names apart.
#[expect(
    clippy::disallowed_methods,
    reason = "the name of a scratch folder, not a record; the retry's counter tells names apart (R18)"
)]
fn clock_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos())
}

#[cfg(test)]
mod tests;
