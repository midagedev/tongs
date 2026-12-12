//! The macOS carrier: one end of a socket pair. Both ends ask for a buffer as large as the handoff, so one write into
//! the pair takes it whole with no reader yet; the writing end is closed, and the other end then reads the bytes and the
//! end of the stream.

use std::os::fd::OwnedFd;

use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::{Errno, FdFlags, fcntl_setfd, write};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair, sockopt};

use super::super::LaunchError;
use super::failed;

/// Bytes added to the buffers' size: the kernel counts some of what it queues beside the bytes themselves.
// PIN(2026-12-12): design value, not measured on its own: the measured runs (70,000, 400,000 and 1,000,000 bytes, python,
// macOS 27.2.1) held whole with 4,096 more than the handoff, and a refusal of a handoff that did not fit is named.
const SLACK: usize = 4096;

/// The reading end of a socket pair that holds `payload` whole, whose descriptor survives `exec`.
///
/// # Errors
///
/// [`LaunchError::Handover`] naming the step the system refused, and [`LaunchError::TooLarge`] when the pair took less
/// than the whole handoff (the bytes are never cut and sent).
pub(in crate::launch) fn make(payload: &[u8]) -> Result<OwnedFd, LaunchError> {
    let (writer, reader) = socketpair(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::empty(),
        None,
    )
    .map_err(failed("make the socket pair"))?;
    let room = payload.len().saturating_add(SLACK);
    for end in [&writer, &reader] {
        sockopt::set_socket_send_buffer_size(end, room).map_err(failed("size the send buffer"))?;
        sockopt::set_socket_recv_buffer_size(end, room)
            .map_err(failed("size the receive buffer"))?;
    }
    fcntl_setfl(&writer, OFlags::NONBLOCK).map_err(failed("make the writing end nonblocking"))?;
    // One write with no reader: whatever the pair does not take is not handed over, and a handoff that is cut is refused
    // here by name.
    let written = match write(&writer, payload) {
        Ok(written) => written,
        Err(Errno::AGAIN) => 0,
        Err(error) => return Err(failed("write the environment")(error)),
    };
    if written != payload.len() {
        return Err(LaunchError::TooLarge {
            bytes: payload.len(),
            room: written,
        });
    }
    // The writing end closes, so the reading end gets the bytes and then the end of the stream.
    drop(writer);
    fcntl_setfd(&reader, FdFlags::empty()).map_err(failed("keep the descriptor across exec"))?;
    Ok(reader)
}

/// Whether `descriptor` is what [`make`] makes: a socket.
pub(in crate::launch) fn is_one(descriptor: &OwnedFd) -> bool {
    rustix::fs::fstat(descriptor).is_ok_and(|stat| {
        rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::Socket
    })
}
