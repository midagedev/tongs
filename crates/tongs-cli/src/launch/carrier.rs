#[cfg(target_os = "linux")]
mod memfd;
#[cfg(any(target_os = "macos", test))]
mod socket;

use std::io;

use rustix::io::Errno;

use super::LaunchError;

#[cfg(target_os = "linux")]
pub(super) use self::memfd::{is_one, make};
#[cfg(target_os = "macos")]
pub(super) use self::socket::{is_one, make};

fn failed(op: &'static str) -> impl Fn(Errno) -> LaunchError {
    move |error| LaunchError::Handover {
        op,
        error: io::Error::from(error),
    }
}

#[cfg(test)]
mod tests;
