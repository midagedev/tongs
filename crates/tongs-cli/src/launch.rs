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

pub(crate) const MARKER: &str = "TONGS_LAUNCH";

pub(crate) const RESUME_TOKEN: &str = "OSC7577_TOKEN";

// PIN(2026-12-12): derived by searching the locked dependencies' sources for `env::var`, `var_os` and `getenv` (the
// tree as of this change: `crossterm` 0.29, `rustls-native-certs` 0.8, `openssl-probe` 0.2, `std`); a new dependency
// that reads the environment is a reason to add its name here.
// WHY: the first seven are what a `shell` command gets anyway (SECURITY.md); the other five are read by a library from the
// real environment, not through `Environment` (crossterm: `COLORTERM`, `NO_COLOR`; the TLS root loader: `SSL_CERT_FILE`,
// `SSL_CERT_DIR`; std: `RUST_BACKTRACE`), each a flag or a path and never a credential.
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

pub(crate) struct Environment {
    vars: Vec<(OsString, OsString)>,
}

impl Environment {
    pub(crate) fn new(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        let named: BTreeMap<OsString, OsString> = vars.into_iter().collect();
        Self {
            vars: named.into_iter().collect(),
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<OsString> {
        self.vars
            .binary_search_by(|(held, _)| held.as_os_str().cmp(OsStr::new(name)))
            .ok()
            .and_then(|at| self.vars.get(at))
            .map(|(_, value)| value.clone())
    }

    // WHY: a program with the token can replace the command the terminal restores this session with.
    pub(crate) fn person(&self) -> HeldEnv {
        HeldEnv::new(
            self.vars
                .iter()
                .filter(|(name, _)| name != RESUME_TOKEN)
                .cloned(),
        )
    }
}

impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.vars.iter().map(|(name, _)| name))
            .finish()
    }
}

pub(crate) fn person_command(person: &HeldEnv, program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_clear().envs(person.vars());
    command
}

#[derive(Clone, Debug)]
pub(crate) struct Start {
    pub(crate) program: PathBuf,
    pub(crate) argv: Vec<OsString>,
}

// WHY: the first image's environment block is readable by a child of the same user (`/proc/PID/environ`) and cannot
// be erased without `unsafe` (R1), so the first image hands the environment over and `exec`s itself with `RETAINED`.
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

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn enter(
    vars: &[(OsString, OsString)],
    _start: &Start,
) -> Result<Environment, LaunchError> {
    Ok(Environment::new(vars.iter().cloned()))
}

#[derive(Debug)]
pub(crate) enum LaunchError {
    Exec {
        program: PathBuf,
        error: io::Error,
    },
    Handover {
        op: &'static str,
        error: io::Error,
    },
    TooLarge {
        bytes: usize,
        room: usize,
    },
    Marker {
        value: String,
    },
    Receive {
        op: &'static str,
        error: io::Error,
    },
    Handoff(HandoffError),
    #[cfg(target_os = "linux")]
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
            #[cfg(target_os = "linux")]
            Self::Hardening(error) => write!(
                f,
                "launch_not_hardened: the system refused to make this process undumpable ({error}) — without it a \
                 command of yours could read the environment tongs holds, so tongs does not start"
            ),
        }
    }
}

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
#[cfg(test)]
pub(crate) use tests::in_a_child;
