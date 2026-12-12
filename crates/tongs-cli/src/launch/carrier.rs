//! What the handoff travels in: an anonymous object that the first image fills whole before it starts the second, and
//! that the second reads to its end. It has no name, is never on disk, and its descriptor is the one thing the two
//! images share.
//!
//! One shape, two objects, because no one object is safe and large on both systems:
//!
//! - **Linux**: a sealed `memfd` (`memfd.rs`). It holds any size, and is sealed against change.
//! - **macOS**: one end of a socket pair whose buffers are sized to the handoff (`socket.rs`). A pipe takes 65,536 bytes
//!   there and no more [m: python, one `os.write` into an empty pipe, macOS 27.2.1]. A POSIX shared-memory object takes
//!   neither `read` nor `write` (`ENXIO`, and `ESPIPE` for `pwrite` [m: python, the same machine]), so it can only be
//!   mapped, and mapping needs `unsafe` (R1). A socket pair whose two ends ask for a buffer of the handoff's size holds
//!   it in one write, up to 4 MiB tried [m: python, same machine; the kernel's own bound, `kern.ipc.maxsockbuf`, is 8 MiB].
//!
//! The socket pair is also built on Linux in tests, so the code that only macOS runs is compiled and exercised wherever
//! the tests run, within what Linux's socket buffers take.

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

/// The error of a step that failed, with the name of the step.
fn failed(op: &'static str) -> impl Fn(Errno) -> LaunchError {
    move |error| LaunchError::Handover {
        op,
        error: io::Error::from(error),
    }
}

#[cfg(test)]
mod tests;
