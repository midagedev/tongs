//! The process's environment, taken in once at the top of `main` and held in memory (SECURITY.md, "The environment";
//! design §7.5).
//!
//! A command the model runs is a child of this process, and a child of the same user can read its parent's own
//! environment through the operating system: `/proc/PID/environ` on Linux, `sysctl(KERN_PROCARGS2)` (what `ps eww`
//! shows) on macOS. Both read the block the process was started with. Neither `unsetenv` nor an overwrite reliably
//! empties that block, and a block cannot be erased without `unsafe` (R1). So the image that holds the person's
//! environment is never started with it:
//!
//! 1. The **first image**, started by the person's shell, finds no marker in its environment. It packs every variable
//!    ([`handoff`]) into an anonymous object ([`carrier`]: no name, never on disk, whole before anything reads it), and
//!    replaces itself with the same program (`exec`: the
//!    same pid, process group, session, terminal and standard streams) with an environment of [`RETAINED`] and one
//!    marker, `TONGS_LAUNCH=<descriptor>`. `exec` returns only when it failed, and that is a named refusal.
//! 2. The **second image** finds the marker, reads the object once, closes it and holds the variables in an
//!    [`Environment`], which `main` answers every read of the environment from. On Linux it also gives up being dumpable
//!    (`PR_SET_DUMPABLE`), so a process of the same user can read neither `/proc/PID/environ` nor, where `ptrace` is
//!    open to it, the memory the variables now sit in.
//!
//! What a child gets is fixed where it is started and never inherited: the model's `shell` and the MCP servers an
//! explicit allow-list, the person's own `!` lines and editor the whole environment, handed over as a value
//! ([`person_command`], `tongs_core::tools::PersonEnv::Held`).

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod carrier;
mod handoff;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod image;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use tongs_core::tools::HeldEnv;

pub(crate) use self::handoff::HandoffError;

/// The variable that says an image was started by a first one, and which descriptor the handoff is on. It holds no
/// secret.
pub(crate) const MARKER: &str = "TONGS_LAUNCH";

/// The variables the second image's own environment holds, where they are set. Everything else is in memory only.
///
/// The first seven are the ones a `shell` command gets anyway (SECURITY.md), so a read of the second image's
/// environment shows the model nothing it was not given. The others are read by a library from the process's real
/// environment and not through [`Environment`]: `crossterm` reads `COLORTERM` and `NO_COLOR`, the TLS root loader
/// reads `SSL_CERT_FILE` and `SSL_CERT_DIR`, and `std` reads `RUST_BACKTRACE` when a panic is reported. Each is a flag
/// or a path, never a credential.
// PIN(2026-12-12): derived by searching the locked dependencies' sources for `env::var`, `var_os` and `getenv` (the
// tree as of this change: `crossterm` 0.29, `rustls-native-certs` 0.8, `openssl-probe` 0.2, `std`); a new dependency
// that reads the environment is a reason to add its name here.
pub(crate) const RETAINED: [&str; 12] = [
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "TERM",
    "TMPDIR",
    "USER",
    "COLORTERM",
    "NO_COLOR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "RUST_BACKTRACE",
];

/// The person's environment, as the first image found it, held in memory. `Debug` shows the names and never a value.
pub(crate) struct Environment {
    /// Sorted by name (R23), one pair a name.
    vars: Vec<(OsString, OsString)>,
}

impl Environment {
    /// An environment of `vars`; a name given twice keeps its last value.
    pub(crate) fn new(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        let named: BTreeMap<OsString, OsString> = vars.into_iter().collect();
        Self {
            vars: named.into_iter().collect(),
        }
    }

    /// The value of `name`, when it is set.
    pub(crate) fn get(&self, name: &str) -> Option<OsString> {
        self.vars
            .binary_search_by(|(held, _)| held.as_os_str().cmp(OsStr::new(name)))
            .ok()
            .and_then(|at| self.vars.get(at))
            .map(|(_, value)| value.clone())
    }

    /// The whole environment as the value the person's own commands are started with.
    pub(crate) fn person(&self) -> HeldEnv {
        HeldEnv::new(self.vars.iter().cloned())
    }
}

impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.vars.iter().map(|(name, _)| name))
            .finish()
    }
}

/// A command that starts with exactly the person's environment and none of this process's: the only way the CLI starts
/// a program the person owns (their editor).
pub(crate) fn person_command(person: &HeldEnv, program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_clear().envs(person.vars());
    command
}

/// How this process was started: the program to start again and its argument vector, the program name first.
#[derive(Clone, Debug)]
pub(crate) struct Start {
    /// The file the first image starts again.
    pub(crate) program: PathBuf,
    /// `argv`, with the program name as it was given.
    pub(crate) argv: Vec<OsString>,
}

/// Takes the environment in, and returns it as the second image holds it. For the first image this does not return:
/// it replaces the process, and returns only the error when it could not.
///
/// # Errors
///
/// A [`LaunchError`] when the first image could not hand the environment over or start again, or the second could not
/// receive it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn enter(
    vars: &[(OsString, OsString)],
    start: &Start,
) -> Result<Environment, LaunchError> {
    match image::marker(vars)? {
        None => match image::first(vars, start)? {},
        Some(descriptor) => image::second(descriptor),
    }
}

/// Takes the environment in. Other systems do not start themselves again: the process's own environment is the
/// person's, as it was before this module, and SECURITY.md says so.
///
/// # Errors
///
/// None on this system.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn enter(
    vars: &[(OsString, OsString)],
    _start: &Start,
) -> Result<Environment, LaunchError> {
    Ok(Environment::new(vars.iter().cloned()))
}

/// Why the environment could not be taken in. Each has a name that the line repeats (R3).
#[derive(Debug)]
pub(crate) enum LaunchError {
    /// The first image could not start the program again.
    Exec {
        /// The file it tried to start.
        program: PathBuf,
        /// What the system said.
        error: io::Error,
    },
    /// The object the environment travels in could not be made, filled or kept across `exec`.
    Handover {
        /// What was being done.
        op: &'static str,
        /// What the system said.
        error: io::Error,
    },
    /// The environment does not fit in one handoff.
    TooLarge {
        /// The bytes of the handoff.
        bytes: usize,
        /// The most the object took, or the most a handoff holds.
        room: usize,
    },
    /// `TONGS_LAUNCH` is set and is not a descriptor number this process can have been handed.
    Marker {
        /// The value, as text.
        value: String,
    },
    /// The descriptor the marker names could not be opened, read or closed.
    Receive {
        /// What was being done.
        op: &'static str,
        /// What the system said.
        error: io::Error,
    },
    /// What came on the descriptor is not a handoff made for this process.
    Handoff(HandoffError),
    /// The system refused to make this process undumpable.
    Hardening(io::Error),
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exec { program, error } => write!(
                f,
                "launch_exec_failed: could not start {} again with a small environment ({error}) — tongs starts itself \
                 once so that your environment is not readable from this process; check that the file is still there \
                 and may be run",
                program.display()
            ),
            Self::Handover { op, error } => write!(
                f,
                "launch_handover_failed: could not {op} ({error}) — the environment is handed to the second start in \
                 an anonymous memory file (Linux) or socket (macOS); check the limits on open files and on memory"
            ),
            Self::TooLarge { bytes, room } => write!(
                f,
                "launch_environment_too_large: the environment is {bytes} bytes and only {room} can be handed over — \
                 start tongs with a smaller one (for example `env -i PATH=\"$PATH\" HOME=\"$HOME\" tongs …` and the \
                 variables it needs)"
            ),
            Self::Marker { value } => write!(
                f,
                "launch_marker_bad: {MARKER} is set to `{value}`, which is not the descriptor of a handoff made for this \
                 process — unset {MARKER} (tongs sets it itself, for its own second start)"
            ),
            Self::Receive { op, error } => write!(
                f,
                "launch_receive_failed: could not {op} ({error}) — the second start reads its environment from a \
                 descriptor its first start left open; if {MARKER} was set by hand, unset it"
            ),
            Self::Handoff(error) => write!(
                f,
                "launch_handoff_bad: {} — if {MARKER} was set by hand, unset it",
                handoff_text(*error)
            ),
            Self::Hardening(error) => write!(
                f,
                "launch_not_hardened: the system refused to make this process undumpable ({error}) — without it a \
                 command of yours could read the environment tongs holds, so tongs does not start"
            ),
        }
    }
}

/// What a bad handoff says.
fn handoff_text(error: HandoffError) -> String {
    match error {
        HandoffError::Short => "what arrived ends inside its header".to_owned(),
        HandoffError::Magic => "what arrived is not an environment handoff".to_owned(),
        HandoffError::Process { expected, found } => {
            format!("what arrived was made for process {found}, and this is process {expected}")
        }
        HandoffError::Length { header, found } => {
            format!("what arrived says it holds {header} bytes and holds {found}")
        }
        HandoffError::Unterminated => "a variable in what arrived is not closed".to_owned(),
        HandoffError::Name => "a variable in what arrived has no name".to_owned(),
    }
}

#[cfg(test)]
mod tests;
