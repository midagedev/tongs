//! The sandbox's named refusals: why an OS cannot confine a command ([`Unavailable`]) and what can go wrong with one
//! command's confinement ([`SandboxError`]). Each is `<name>: <what> — <next step>` (R3).

use std::fmt;
use std::io;

use thiserror::Error;

use super::Kept;

/// Why this machine cannot enforce the `work-folder` sandbox. The probe finds it once ([`super::Probe`]), or the
/// session does ([`Self::ProtectedInsideWriteRoot`]); a host that asked for the sandbox by name refuses to run commands
/// on it ([`super::SandboxState::Refused`]), one that did not ask runs them unconfined and says so
/// ([`super::SandboxState::NoSandbox`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// The Linux kernel has no Landlock.
    NoLandlock,
    /// The kernel has Landlock and it is switched off.
    LandlockOff,
    /// Landlock cannot confine a truncate before ABI 3.
    KernelTooOld {
        /// The ABI the kernel reports.
        abi: u32,
    },
    /// The system refused to restrict the probe's thread: a container or a policy forbids it.
    Blocked {
        /// What was being done.
        op: &'static str,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
    /// The seccomp filter cannot be built for this CPU.
    NoSeccompArch {
        /// The CPU architecture, as Rust names it.
        arch: &'static str,
    },
    /// macOS has no `sandbox-exec` where it is expected.
    NoSandboxExec,
    /// tongs already runs inside another sandbox, and a sandbox cannot be applied inside one.
    Nested,
    /// A place of tongs's own (its config file, its state directory) lies inside the work folder, and this system
    /// cannot keep a place read-only inside a folder a command may write: Landlock only grants, so a rule for the work
    /// folder covers everything below it. (The macOS profile carves the place out instead, and never gives this.)
    ProtectedInsideWriteRoot {
        /// The first such place: the config file before the state directory.
        place: Kept,
    },
    /// No engine exists for this operating system.
    NoEngine {
        /// The operating system, as Rust names it.
        os: &'static str,
    },
}

impl Unavailable {
    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NoLandlock
            | Self::LandlockOff
            | Self::NoSeccompArch { .. }
            | Self::NoSandboxExec
            | Self::NoEngine { .. } => "sandbox_unavailable",
            Self::KernelTooOld { .. } => "sandbox_kernel_too_old",
            Self::Blocked { .. } => "sandbox_blocked",
            Self::Nested => "sandbox_nested",
            Self::ProtectedInsideWriteRoot { .. } => "sandbox_protected_inside_write_root",
        }
    }

    /// What is missing, without the name and the next step: the part a status row repeats after the name.
    #[must_use]
    pub fn what(&self) -> String {
        match self {
            Self::NoLandlock => "this kernel was built without Landlock".to_owned(),
            Self::LandlockOff => "Landlock is disabled on this kernel".to_owned(),
            Self::KernelTooOld { abi } => {
                format!("Landlock ABI {abi} cannot confine truncate; Linux 6.2 or later")
            }
            Self::Blocked { op, kind } => format!("the system refused to {op} ({kind})"),
            Self::NoSeccompArch { arch } => {
                format!("the seccomp filter cannot be built for {arch}")
            }
            Self::NoSandboxExec => "/usr/bin/sandbox-exec is missing".to_owned(),
            Self::Nested => {
                "tongs runs inside another sandbox, which a second one cannot be applied in; the outer one is the floor"
                    .to_owned()
            }
            Self::NoEngine { os } => format!("there is no sandbox engine for {os}"),
            Self::ProtectedInsideWriteRoot { place } => format!(
                "the {} lies inside the work folder ({}), which a command may write, and Landlock cannot make it read-only there",
                place.what(),
                place.path().display()
            ),
        }
    }

    /// What a person can do about it.
    #[must_use]
    pub const fn next_step(&self) -> &'static str {
        match self {
            Self::NoLandlock => {
                "use a kernel built with CONFIG_SECURITY_LANDLOCK (Linux 6.2 or later), or set the sandbox to off"
            }
            Self::LandlockOff => {
                "add `landlock` to the lsm= list of the kernel command line (docs.kernel.org, Landlock, boot time configuration), or set the sandbox to off"
            }
            Self::KernelTooOld { .. } => "use a newer kernel, or set the sandbox to off",
            Self::Blocked { .. } => {
                "run where Landlock and seccomp are allowed, or set the sandbox to off"
            }
            Self::ProtectedInsideWriteRoot { place } => place.next_step(),
            Self::NoSeccompArch { .. }
            | Self::NoEngine { .. }
            | Self::NoSandboxExec
            | Self::Nested => "set the sandbox to off to run without one",
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} — {}", self.name(), self.what(), self.next_step())
    }
}

impl std::error::Error for Unavailable {}

/// What can go wrong with one command's confinement.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SandboxError {
    /// The sandbox was asked for by name and this machine cannot enforce it, so no command runs.
    #[error("{0}")]
    Refused(Unavailable),
    /// The confinement of this one command could not be set up: a folder that was granted cannot be opened, or the
    /// system refused a rule.
    #[error(
        "sandbox_apply_failed: could not {op} ({kind}) — check that the work folder and the session's temp folder still exist"
    )]
    Apply {
        /// What was being done.
        op: &'static str,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
    /// The system applied less than the whole restriction, which is not a sandbox.
    #[error(
        "sandbox_not_enforced: the system applied only part of the restriction — use a newer kernel, or set the sandbox to off"
    )]
    NotEnforced,
    /// The confinement names an engine this build has no code for (a probe value made for another system).
    #[error(
        "sandbox_unavailable: the engine {engine} is not one this system can run — set the sandbox to off"
    )]
    WrongEngine {
        /// The engine, as its words say it.
        engine: String,
    },
}

impl SandboxError {
    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Refused(why) => why.name(),
            Self::Apply { .. } => "sandbox_apply_failed",
            Self::NotEnforced => "sandbox_not_enforced",
            Self::WrongEngine { .. } => "sandbox_unavailable",
        }
    }

    /// The text the model reads: what happened, and that the file tools are what is left.
    #[must_use]
    pub fn for_model(&self) -> String {
        match self {
            Self::Refused(why) => format!(
                "{}: {}; commands cannot run in this chat, use the file tools instead and tell the user.",
                why.name(),
                why.what()
            ),
            Self::Apply { .. } | Self::NotEnforced | Self::WrongEngine { .. } => format!(
                "{}: this command was not run because the sandbox could not be set up for it; use the file tools instead and tell the user.",
                self.name()
            ),
        }
    }
}
