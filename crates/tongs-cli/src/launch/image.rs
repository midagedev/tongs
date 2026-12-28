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

pub(super) fn second(descriptor: i32) -> Result<Environment, LaunchError> {
    let receive = |op| {
        move |error: Errno| LaunchError::Receive {
            op,
            error: io::Error::from(error),
        }
    };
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

#[cfg(target_os = "linux")]
fn harden() -> Result<(), LaunchError> {
    use rustix::process::{DumpableBehavior, set_dumpable_behavior};
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|error| LaunchError::Hardening(io::Error::from(error)))
}

#[cfg(not(target_os = "linux"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the shape is the Linux one's, where hardening can fail"
)]
fn harden() -> Result<(), LaunchError> {
    Ok(())
}
