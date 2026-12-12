//! The two images of one process (Linux and macOS): the first hands the environment over and starts the program again,
//! the second receives it. See the module above for why.

use std::convert::Infallible;
use std::ffi::OsString;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::Command;

use rustix::fs::{Mode, OFlags, open};
use rustix::io::{Errno, read};

use super::handoff::{self, MAX};
use super::{LaunchError, MARKER, RETAINED, Start, carrier};
use crate::launch::Environment;

/// The descriptor the marker names, when this process was started by a first image. A marker that is not a number a
/// handoff could be on (0, 1 and 2 are the standard streams) is refused by name: it is a variable somebody set.
///
/// # Errors
///
/// [`LaunchError::Marker`] for a value that is not a descriptor above 2.
pub(super) fn marker(vars: &[(OsString, OsString)]) -> Result<Option<i32>, LaunchError> {
    let Some((_, value)) = vars.iter().find(|(name, _)| name == MARKER) else {
        return Ok(None);
    };
    let text = value.to_string_lossy();
    text.parse::<i32>()
        .ok()
        .filter(|descriptor| *descriptor > 2)
        .map(Some)
        .ok_or_else(|| LaunchError::Marker {
            value: text.into_owned(),
        })
}

/// The variables of `vars` that the second image's own environment holds ([`RETAINED`]), where set.
pub(super) fn retained(vars: &[(OsString, OsString)]) -> Vec<(&OsString, &OsString)> {
    RETAINED
        .iter()
        .filter_map(|name| {
            vars.iter()
                .find(|(held, _)| held == name)
                .map(|(held, value)| (held, value))
        })
        .collect()
}

/// The first image: hands `vars` over in an anonymous object ([`carrier`]) and starts `start.program` again with a small
/// environment and the marker. It does not return on success.
///
/// # Errors
///
/// A [`LaunchError`] when the handoff is too large, the object could not be made or filled, or the program could not be
/// started.
pub(super) fn first(
    vars: &[(OsString, OsString)],
    start: &Start,
) -> Result<Infallible, LaunchError> {
    let payload = handoff::pack(std::process::id(), vars);
    if payload.len() > MAX {
        return Err(LaunchError::TooLarge {
            bytes: payload.len(),
            room: MAX,
        });
    }
    // Filled whole before the second image exists, and left open across `exec`: it was made without close-on-exec.
    let handover = carrier::make(&payload)?;
    let mut command = Command::new(&start.program);
    if let Some((name, rest)) = start.argv.split_first() {
        command.arg0(name).args(rest);
    }
    command.env_clear();
    for (name, value) in retained(vars) {
        command.env(name, value);
    }
    command.env(MARKER, handover.as_raw_fd().to_string());
    let error = command.exec();
    Err(LaunchError::Exec {
        program: start.program.clone(),
        error,
    })
}

/// The second image: reads the handoff from `descriptor`, closes it, and takes the dump rights away before the
/// variables are parsed into memory.
///
/// # Errors
///
/// A [`LaunchError`] when the descriptor cannot be opened, is not what the first image makes, cannot be read or closed,
/// holds what is not a handoff for this process, or the system refuses to make the process undumpable.
pub(super) fn second(descriptor: i32) -> Result<Environment, LaunchError> {
    let receive = |op| {
        move |error: Errno| LaunchError::Receive {
            op,
            error: io::Error::from(error),
        }
    };
    // A descriptor cannot be adopted by its number without `unsafe` (R1), so it is opened again by name: the same object,
    // a second descriptor of this process that the program owns and closes on `exec` (for a memory file a new open of it,
    // read from its start). The inherited one is closed below.
    let held = open(
        format!("/dev/fd/{descriptor}"),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(receive("open the handoff"))?;
    if !carrier::is_one(&held) {
        return Err(LaunchError::Marker {
            value: descriptor.to_string(),
        });
    }
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match read(&held, &mut chunk[..]) {
            // The first image filled the object and closed its end before it started this one, so nothing more is coming:
            // the end of the file or stream, or a read that would wait, is the end of what there is, and a handoff that
            // stops short is refused by its length.
            Ok(0) | Err(Errno::AGAIN) => break,
            Ok(count) => {
                bytes.extend_from_slice(chunk.get(..count).unwrap_or_default());
                if bytes.len() > MAX + 64 {
                    return Err(LaunchError::TooLarge {
                        bytes: bytes.len(),
                        room: MAX,
                    });
                }
            }
            Err(Errno::INTR) => {}
            Err(error) => return Err(receive("read the handoff")(error)),
        }
    }
    drop(held);
    nix::unistd::close(descriptor).map_err(|error| LaunchError::Receive {
        op: "close the handoff's descriptor",
        error: io::Error::from(error),
    })?;
    harden()?;
    let vars = handoff::unpack(&bytes, std::process::id()).map_err(LaunchError::Handoff)?;
    Ok(Environment::new(vars))
}

/// Gives up being dumpable (Linux): the files of `/proc/PID` that show this process's environment and memory are then
/// the system's to read, not the same user's. `exec` sets the attribute again, so it is set here, in the image that keeps
/// the variables.
#[cfg(target_os = "linux")]
fn harden() -> Result<(), LaunchError> {
    use rustix::process::{DumpableBehavior, set_dumpable_behavior};
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|error| LaunchError::Hardening(io::Error::from(error)))
}

/// macOS reads another process's environment through `sysctl`, which the first image's small environment already answers;
/// its memory is not readable by a process that holds no debugging right.
#[cfg(not(target_os = "linux"))]
fn harden() -> Result<(), LaunchError> {
    Ok(())
}
