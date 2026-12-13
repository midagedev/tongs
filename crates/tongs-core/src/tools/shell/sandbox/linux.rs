//! Linux: Landlock for the writes and a seccomp filter for the terminal ioctls, both applied to the calling thread, which
//! then starts the command and ends. A restriction on a thread is inherited by every process it starts and cannot be
//! lifted by them (docs.kernel.org Landlock, "Inheritance"; seccomp(2)), and it binds no other thread of tongs: the host
//! itself is never restricted. No `unsafe` here (R1): the two crates hold it.
//!
//! The thread must be one that is made for the command and ends with it. A pool thread (`spawn_blocking`) is reused, so
//! a restriction put on it would bind the file work that comes after.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use landlock::{
    ABI, AccessFs, BitFlags, CompatLevel, Compatible, LandlockStatus, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreated, RulesetCreatedAttr, RulesetError, RulesetStatus,
};
use nix::libc;
use seccompiler::{
    BackendError, BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition,
    SeccompFilter, SeccompRule, TargetArch,
};

use super::{Engine, SandboxError, Unavailable, WorkConfinement, WritePlace};

/// The Landlock ABI that can confine every write, truncate included: ABI 1 and 2 let a command truncate any file it can
/// open for reading (`open(O_RDONLY | O_TRUNC)`), so a sandbox on them would not hold its promise.
// PIN(2026-12-11): design value, tongssandbox D2; [r: landlock(7), "truncating files does not require the
// LANDLOCK_ACCESS_FS_WRITE_FILE right" before ABI 3].
const MIN_ABI: ABI = ABI::V3;

/// `TIOCSTI`: push a byte into a terminal's input queue as if it was typed. A command that may do it can answer an
/// approval card.
// PIN(2026-12-11): [r: asm-generic/ioctls.h] the value on x86_64, aarch64 and riscv64, the three CPUs seccompiler builds
// a filter for; a test holds it to libc's.
const TIOCSTI: u64 = 0x5412;

/// `TIOCLINUX`: the Linux console's own controls, which include pasting into its input.
// PIN(2026-12-11): [r: asm-generic/ioctls.h] as `TIOCSTI` above.
const TIOCLINUX: u64 = 0x541C;

/// The errno the refused ioctls return.
// PIN(2026-12-11): [r: asm-generic/errno-base.h] EPERM is 1 on every Linux CPU.
const EPERM: u32 = 1;

/// The index of `ioctl`'s request argument.
const IOCTL_REQUEST: u8 = 1;

/// Asks this kernel: restricts a thread made for the purpose with the real rules, the write accesses of Landlock ABI 3
/// and the seccomp filter, so a kernel that reports Landlock and refuses to apply it, or a container that forbids
/// seccomp, is found here and named.
pub(super) fn detect() -> Result<Engine, Unavailable> {
    let thread = std::thread::Builder::new()
        .name("tongs-sandbox-probe".to_owned())
        .spawn(probe_here)
        .map_err(|error| Unavailable::Blocked {
            op: "start the probe thread",
            kind: error.kind(),
        })?;
    thread.join().map_err(|_| Unavailable::Blocked {
        op: "finish the probe thread",
        kind: io::ErrorKind::Other,
    })?
}

/// The probe, run on its own thread: the restriction it makes dies with the thread.
fn probe_here() -> Result<Engine, Unavailable> {
    let blocked = |op: &'static str| {
        move |error: RulesetError| Unavailable::Blocked {
            op,
            kind: kind_of(&error),
        }
    };
    let status = Ruleset::default()
        .handle_access(AccessFs::from_write(MIN_ABI))
        .map_err(blocked("handle the write accesses"))?
        .create()
        .map_err(blocked("create a ruleset"))?
        .restrict_self()
        .map_err(blocked("restrict the probe thread"))?;
    let abi = match status.landlock {
        LandlockStatus::NotImplemented => return Err(Unavailable::NoLandlock),
        LandlockStatus::NotEnabled => return Err(Unavailable::LandlockOff),
        LandlockStatus::Available {
            effective_abi,
            kernel_abi,
        } => u32::try_from(kernel_abi.unwrap_or(effective_abi as i32)).map_err(|_| {
            Unavailable::Blocked {
                op: "read the Landlock ABI",
                kind: io::ErrorKind::InvalidData,
            }
        })?,
    };
    if abi < MIN_ABI as u32 || status.ruleset != RulesetStatus::FullyEnforced {
        return Err(Unavailable::KernelTooOld { abi });
    }
    let filter = tty_filter().map_err(|error| match error {
        FilterError::Arch => Unavailable::NoSeccompArch {
            arch: std::env::consts::ARCH,
        },
        FilterError::Build => Unavailable::Blocked {
            op: "build the seccomp filter",
            kind: io::ErrorKind::InvalidInput,
        },
    })?;
    seccompiler::apply_filter(&filter).map_err(|error| Unavailable::Blocked {
        op: "install the seccomp filter",
        kind: seccomp_kind(&error),
    })?;
    Ok(Engine::Landlock { abi })
}

/// Restricts the calling thread as `work` says: to write only in its folders and `/dev/null`, and to refuse the terminal
/// ioctls. Everything the thread starts afterwards is held to the same.
///
/// # Errors
///
/// What [`landlock_this_thread`] and [`seccomp_this_thread`] return.
pub(super) fn restrict_this_thread(work: &WorkConfinement) -> Result<(), SandboxError> {
    landlock_this_thread(work)?;
    seccomp_this_thread()
}

/// The Landlock half of [`restrict_this_thread`]: the thread may write only in `work`'s folders, `/dev/null` and the device
/// nodes `work` names. The
/// ruleset is built here, for this command, because a rule holds the folder it was opened on: one built at the session's
/// start would leave a work folder that was removed and made again unwritable, or worse, a stale one.
///
/// # Errors
///
/// [`SandboxError::Apply`] when a folder cannot be opened or the system refuses a rule;
/// [`SandboxError::NotEnforced`] when Landlock applied less than the whole ruleset.
pub(crate) fn landlock_this_thread(work: &WorkConfinement) -> Result<(), SandboxError> {
    let apply = |op: &'static str| {
        move |error: RulesetError| SandboxError::Apply {
            op,
            kind: kind_of(&error),
        }
    };
    let writes = AccessFs::from_write(MIN_ABI);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(writes)
        .map_err(apply("handle the write accesses"))?
        .create()
        .map_err(apply("create the ruleset"))?;
    for (place, what) in work.write_rules() {
        let access = match what {
            WritePlace::Folder => writes,
            // A file takes the write and the truncate: `/dev/null`, and each device node the confinement names.
            WritePlace::Node => AccessFs::from_file(MIN_ABI) & writes,
        };
        ruleset = grant(ruleset, &place, access)?;
    }
    let status = ruleset
        .restrict_self()
        .map_err(apply("restrict the thread"))?;
    if status.ruleset == RulesetStatus::FullyEnforced {
        Ok(())
    } else {
        Err(SandboxError::NotEnforced)
    }
}

/// The seccomp half of [`restrict_this_thread`]: the thread's `ioctl` refuses `TIOCSTI` and `TIOCLINUX`.
///
/// # Errors
///
/// [`SandboxError::Apply`] when the filter cannot be built or the system refuses it.
pub(crate) fn seccomp_this_thread() -> Result<(), SandboxError> {
    let filter = tty_filter().map_err(|_| SandboxError::Apply {
        op: "build the seccomp filter",
        kind: io::ErrorKind::InvalidInput,
    })?;
    seccompiler::apply_filter(&filter).map_err(|error| SandboxError::Apply {
        op: "install the seccomp filter",
        kind: seccomp_kind(&error),
    })
}

/// `ruleset` with `access` allowed below `path`; a path that cannot be opened is an error, never a rule left out (the
/// crate's own `path_beneath_rules` drops such a path in silence).
fn grant(
    ruleset: RulesetCreated,
    path: &Path,
    access: BitFlags<AccessFs>,
) -> Result<RulesetCreated, SandboxError> {
    let fd = PathFd::new(path).map_err(|error| SandboxError::Apply {
        op: "open a writable folder",
        kind: kind_of(&error),
    })?;
    ruleset
        .add_rule(PathBeneath::new(fd, access))
        .map_err(|error| SandboxError::Apply {
            op: "add a rule",
            kind: kind_of(&error),
        })
}

/// Why the filter could not be made.
#[derive(Debug)]
enum FilterError {
    /// seccompiler has no table for this CPU.
    Arch,
    /// The filter was refused while it was built.
    Build,
}

/// The filter: `ioctl` with `TIOCSTI` or `TIOCLINUX` as its request returns `EPERM`, and every other call goes through.
/// The request is compared as the 32 bits the kernel reads of it. A process of another ABI (32-bit code on a 64-bit
/// kernel) fails the filter's own architecture check and is killed.
fn tty_filter() -> Result<BpfProgram, FilterError> {
    let arch = TargetArch::try_from(std::env::consts::ARCH).map_err(|_| FilterError::Arch)?;
    let refuse = |request: u64| -> Result<SeccompRule, BackendError> {
        SeccompRule::new(vec![SeccompCondition::new(
            IOCTL_REQUEST,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::Eq,
            request,
        )?])
    };
    let rules = vec![
        refuse(TIOCSTI).map_err(|_| FilterError::Build)?,
        refuse(TIOCLINUX).map_err(|_| FilterError::Build)?,
    ];
    let filter = SeccompFilter::new(
        BTreeMap::from([(libc::SYS_ioctl, rules)]),
        SeccompAction::Allow,
        SeccompAction::Errno(EPERM),
        arch,
    )
    .map_err(|_| FilterError::Build)?;
    BpfProgram::try_from(filter).map_err(|_| FilterError::Build)
}

/// The kind of the operating system's error at the bottom of `error`'s chain, or `Other` for an error the crate raised
/// itself (an access it would not combine): the kind names where to look, and the chain's text is not kept.
fn kind_of(error: &(dyn std::error::Error + 'static)) -> io::ErrorKind {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(io_error) = error.downcast_ref::<io::Error>() {
            return io_error.kind();
        }
        current = error.source();
    }
    io::ErrorKind::Other
}

/// The kind of a seccompiler error.
fn seccomp_kind(error: &seccompiler::Error) -> io::ErrorKind {
    match error {
        seccompiler::Error::Prctl(error) | seccompiler::Error::Seccomp(error) => error.kind(),
        seccompiler::Error::Backend(_)
        | seccompiler::Error::EmptyFilter
        | seccompiler::Error::ThreadSync(_) => io::ErrorKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `libc` names these two requests for the gnu targets only, so the check against it is made there.
    #[cfg(target_env = "gnu")]
    #[test]
    fn the_refused_requests_are_the_kernels_numbers() {
        assert_eq!(
            libc::TIOCSTI,
            TIOCSTI,
            "TIOCSTI is the value libc has for this CPU"
        );
        assert_eq!(
            libc::TIOCLINUX,
            TIOCLINUX,
            "TIOCLINUX is the value libc has for this CPU"
        );
    }

    /// The part of the seccomp half spent in user space (`tty_filter`), alone: what a held program would save per
    /// command. A measurement for a quiet machine: `cargo test -p tongs-core --lib building_the_filter -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "a measurement for a quiet machine, not a check"]
    fn building_the_filter_costs() {
        use std::time::Instant;
        let mut samples: Vec<f64> = (0..1000)
            .map(|_| {
                let started = Instant::now();
                let program = tty_filter().expect("the filter builds");
                let took = started.elapsed().as_secs_f64() * 1e6;
                assert!(!program.is_empty());
                took
            })
            .collect();
        crate::sort::by(&mut samples, f64::total_cmp);
        println!(
            "the_parts_of_the_cost: tty_filter() alone, 1000 builds: median {:.1} us, p90 {:.1} us",
            samples[499], samples[899]
        );
    }
}
