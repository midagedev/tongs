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

// PIN(2026-12-11): design value, tongssandbox D2; [r: landlock(7), "truncating files does not require the
// LANDLOCK_ACCESS_FS_WRITE_FILE right" before ABI 3].
const ABI_THAT_CONFINES_TRUNCATE: ABI = ABI::V3;

// PIN(2026-12-11): [r: asm-generic/ioctls.h] the value on x86_64, aarch64 and riscv64, the three CPUs seccompiler builds
// a filter for; a test holds it to libc's.
const TIOCSTI: u64 = 0x5412;

// PIN(2026-12-11): [r: asm-generic/ioctls.h] as `TIOCSTI` above.
const TIOCLINUX: u64 = 0x541C;

// PIN(2026-12-11): [r: asm-generic/errno-base.h] EPERM is 1 on every Linux CPU.
const EPERM: u32 = 1;

const IOCTL_REQUEST: u8 = 1;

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

fn probe_here() -> Result<Engine, Unavailable> {
    let blocked = |op: &'static str| {
        move |error: RulesetError| Unavailable::Blocked {
            op,
            kind: kind_of(&error),
        }
    };
    let status = Ruleset::default()
        .handle_access(AccessFs::from_write(ABI_THAT_CONFINES_TRUNCATE))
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
    if abi < ABI_THAT_CONFINES_TRUNCATE as u32 || status.ruleset != RulesetStatus::FullyEnforced {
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

pub(super) fn restrict_this_thread(work: &WorkConfinement) -> Result<(), SandboxError> {
    landlock_this_thread(work)?;
    seccomp_this_thread()
}

pub(crate) fn landlock_this_thread(work: &WorkConfinement) -> Result<(), SandboxError> {
    let apply = |op: &'static str| {
        move |error: RulesetError| SandboxError::Apply {
            op,
            kind: kind_of(&error),
        }
    };
    let writes = AccessFs::from_write(ABI_THAT_CONFINES_TRUNCATE);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(writes)
        .map_err(apply("handle the write accesses"))?
        .create()
        .map_err(apply("create the ruleset"))?;
    for (place, what) in work.write_rules() {
        let access = match what {
            WritePlace::Folder => writes,
            WritePlace::Node => AccessFs::from_file(ABI_THAT_CONFINES_TRUNCATE) & writes,
        };
        ruleset = grant(ruleset, &place, access, what)?;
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

fn grant(
    ruleset: RulesetCreated,
    path: &Path,
    access: BitFlags<AccessFs>,
    what: WritePlace,
) -> Result<RulesetCreated, SandboxError> {
    let op = match what {
        WritePlace::Folder => "open a writable folder",
        WritePlace::Node => "open a writable device",
    };
    // WHY: a path that cannot be opened is an error, never a rule left out: landlock's own `path_beneath_rules` drops such
    // a path in silence.
    let fd = PathFd::new(path).map_err(|error| SandboxError::Apply {
        op,
        kind: kind_of(&error),
    })?;
    ruleset
        .add_rule(PathBeneath::new(fd, access))
        .map_err(|error| SandboxError::Apply {
            op: "add a rule",
            kind: kind_of(&error),
        })
}

#[derive(Debug)]
enum FilterError {
    Arch,
    Build,
}

// WHY: a process of another ABI (32-bit code on a 64-bit kernel) fails the filter's own architecture check and is killed,
// not let through; the request is compared as the 32 bits the kernel reads of it (`Dword`), not the register's 64.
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
