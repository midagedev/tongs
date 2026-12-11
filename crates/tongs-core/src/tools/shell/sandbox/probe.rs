//! What this machine can enforce, found once as a value ([`Probe`]) so a test hands the resolver any answer the
//! machine could give (R18: no global holds it).

use super::error::Unavailable;

/// What enforces the sandbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Engine {
    /// Linux: Landlock for the writes and a seccomp filter for the terminal ioctls.
    Landlock {
        /// The Landlock ABI the kernel reports.
        abi: u32,
    },
    /// macOS: `/usr/bin/sandbox-exec` with a deny-default profile.
    Seatbelt,
}

impl Engine {
    /// The engine in words, as a status row and `tongs config` say it.
    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Landlock { abi } => format!("landlock ABI {abi}"),
            Self::Seatbelt => "seatbelt".to_owned(),
        }
    }
}

/// What the machine can do about the `work-folder` sandbox: an engine that enforces it, or the named reason none does.
/// [`Probe::detect`] asks the machine once, and the result is a plain value a test can make
/// ([`Probe::ready`], [`Probe::unavailable`]) for every case the machine itself cannot be put in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe(Result<Engine, Unavailable>);

impl Probe {
    /// A machine that enforces with `engine`.
    #[must_use]
    pub const fn ready(engine: Engine) -> Self {
        Self(Ok(engine))
    }

    /// A machine that cannot, for `why`.
    #[must_use]
    pub const fn unavailable(why: Unavailable) -> Self {
        Self(Err(why))
    }

    /// The answer: the engine, or why there is none.
    pub const fn answer(&self) -> &Result<Engine, Unavailable> {
        &self.0
    }

    /// Asks this machine. On Linux it restricts a throwaway thread with the real rules (the write accesses of Landlock
    /// ABI 3 and the seccomp filter), so a kernel that reports Landlock but refuses to apply it is found here; on macOS
    /// it runs `sandbox-exec` once on a profile that allows everything, so a tongs that already runs inside a sandbox
    /// is found here. It blocks for that one probe, so a host calls it once, not per command.
    #[must_use]
    pub fn detect() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self(super::linux::detect())
        }
        #[cfg(target_os = "macos")]
        {
            Self(super::macos::detect())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Self(Err(Unavailable::NoEngine {
                os: std::env::consts::OS,
            }))
        }
    }
}
