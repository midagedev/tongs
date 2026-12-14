use std::fmt;
use std::io;

use thiserror::Error;

use super::Kept;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    NoLandlock,
    LandlockOff,
    KernelTooOld {
        abi: u32,
    },
    Blocked {
        op: &'static str,
        kind: io::ErrorKind,
    },
    NoSeccompArch {
        arch: &'static str,
    },
    NoSandboxExec,
    Nested,
    ProtectedInsideWriteRoot {
        place: Kept,
    },
    NoEngine {
        os: &'static str,
    },
}

impl Unavailable {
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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SandboxError {
    #[error("{0}")]
    Refused(Unavailable),
    #[error(
        "sandbox_apply_failed: could not {op} ({kind}) — check that the work folder and the session's temp folder still exist"
    )]
    Apply {
        op: &'static str,
        kind: io::ErrorKind,
    },
    #[error(
        "sandbox_not_enforced: the system applied only part of the restriction — use a newer kernel, or set the sandbox to off"
    )]
    NotEnforced,
    #[error(
        "sandbox_unavailable: the engine {engine} is not one this system can run — set the sandbox to off"
    )]
    WrongEngine { engine: String },
}

impl SandboxError {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Refused(why) => why.name(),
            Self::Apply { .. } => "sandbox_apply_failed",
            Self::NotEnforced => "sandbox_not_enforced",
            Self::WrongEngine { .. } => "sandbox_unavailable",
        }
    }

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
