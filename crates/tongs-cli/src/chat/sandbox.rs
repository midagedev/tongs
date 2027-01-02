use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tongs_core::tools::{Kept, Probe, Protected, SandboxChoice, SandboxState};
use tongs_core::workfolder::{Access, WorkFolder};
use tongs_tui::{CommandWrites, SandboxShown};

use crate::app::Env;
use crate::config::Resolved;
use crate::failure::Failure;

const FALLBACK_BASE: &str = "/tmp";

const NAME_TRIES: u32 = 8;

#[derive(Debug)]
pub(crate) struct Held {
    state: SandboxState,
    row: Option<String>,
    _temp: Option<TempFolder>,
}

impl Held {
    pub(crate) fn open(
        no_tools: bool,
        settings: &Resolved,
        env: Env<'_>,
        protected: &Protected,
    ) -> Result<Self, Failure> {
        if no_tools {
            return Ok(Self::of(SandboxState::Off, None));
        }
        let mut held = Self::with(
            settings.sandbox_choice()?,
            &Probe::detect(),
            env,
            &Kept::of(protected),
        )?;
        held.state = held.state.with_frozen(protected.frozen_rules());
        Ok(held)
    }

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

    pub(crate) fn state(&self) -> SandboxState {
        self.state.clone()
    }

    // WHY: unconfined, a command writes in the machine's temp folder anyway, so the file tools may too.
    pub(crate) fn shared_temp(&self, env: Env<'_>) -> Option<PathBuf> {
        match self.state {
            SandboxState::Off | SandboxState::NoSandbox(_) => Some(base_of(env)),
            SandboxState::Enforced { .. } | SandboxState::Refused(_) => None,
        }
    }

    pub(crate) fn row(&self) -> Option<String> {
        self.row.clone()
    }

    pub(crate) fn writes(&self, no_tools: bool, work: &WorkFolder) -> CommandWrites {
        if no_tools {
            return CommandWrites::NoTools;
        }
        match &self.state {
            SandboxState::Enforced { .. } => CommandWrites::Confined {
                added: work
                    .added()
                    .iter()
                    .filter(|added| added.access == Access::ReadWrite)
                    .count(),
            },
            SandboxState::Off | SandboxState::NoSandbox(_) => CommandWrites::Anywhere,
            SandboxState::Refused(_) => CommandWrites::Refused,
        }
    }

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

pub(crate) fn base_of(env: Env<'_>) -> PathBuf {
    env("TMPDIR")
        .map(PathBuf::from)
        .filter(|base| base.is_absolute())
        .unwrap_or_else(|| PathBuf::from(FALLBACK_BASE))
}

#[derive(Debug)]
struct TempFolder {
    path: PathBuf,
}

impl TempFolder {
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
        // WHY: the folder holds only what the chat's commands left in their own temp space; one that cannot be removed
        // is left for the system's temp cleaning, and a drop has nobody to tell.
        fs::remove_dir_all(&self.path).ok();
    }
}

fn make_private(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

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
