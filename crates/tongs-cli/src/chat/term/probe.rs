//! The question the chat puts to its terminal at start: does it speak the kitty keyboard protocol?
//!
//! - **One question, two answers.** `CSI ? u` asks for the protocol's flags and `CSI c` for the primary device
//!   attributes. A terminal that has the protocol answers the flags first; every terminal answers the device attributes,
//!   so that answer ends the wait at once ([`parse::Heard`]). A terminal that answers neither is waited for as long as the
//!   `keyboard_probe` setting says ([`listen::listen`]), and is then read as one without the protocol, whose keys are the
//!   legacy ones it has always sent.
//! - **Nothing typed is lost, nothing answered is typed.** The question reads standard input itself, so keys the person
//!   types while it waits are read with it: the bytes outside an escape sequence are kept as typeahead, decoded
//!   ([`decode::decode_typeahead`]) and handed to the input thread to replay first. The bytes of an escape sequence the wait
//!   cut in the middle belong to an answer that did not finish, and are dropped, never typed.
//! - **Off asks nothing.** With `keyboard_probe` off the terminal is not written to and not read, and its keys are the
//!   legacy ones.

#[cfg(any(unix, test))]
mod decode;
#[cfg(any(unix, test))]
mod listen;
#[cfg(any(unix, test))]
mod parse;
#[cfg(test)]
mod tests;

use std::io;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use rustix::event::{PollFd, PollFlags, Timespec, poll};
#[cfg(unix)]
use rustix::io::Errno;
use tongs_tui::Msg;

use super::hold::Real;
#[cfg(unix)]
use super::hold::Tty as _;
use crate::config::KeyboardProbe;

/// The question: the protocol's flags (`CSI ? u`), then the primary device attributes (`CSI c`), which every terminal
/// answers, so that a terminal without the protocol still replies at once.
#[cfg(any(unix, test))]
const QUERY: &[u8] = b"\x1b[?u\x1b[c";

/// Asks the terminal on standard input and output, as `probe` says, and returns whether it speaks the protocol. The keys
/// the person typed while the question waited are decoded into `typeahead`, in order.
///
/// An answer that could not be had (the terminal could not be written or read) is an error the caller reads as no
/// protocol.
///
/// # Errors
///
/// The terminal's error when the question cannot be written or the answer cannot be read.
#[cfg(unix)]
pub(super) fn ask(tty: &Real, probe: KeyboardProbe, typeahead: &mut Vec<Msg>) -> io::Result<bool> {
    let KeyboardProbe::Within(bound) = probe else {
        return Ok(false);
    };
    tty.write_all(QUERY)?;
    let probed = listen::listen(bound.duration(), Instant::now, read_input)?;
    typeahead.extend(decode::decode_typeahead(&probed.typeahead));
    Ok(probed.heard.speaks_protocol())
}

/// One wait of at most `left` for bytes on standard input, and one read of what came into `buf`.
#[cfg(unix)]
fn read_input(left: Duration, buf: &mut [u8]) -> io::Result<listen::Polled> {
    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    // A wait too long for the system's type is no wait at all, never an unbounded one.
    let timeout = Timespec::try_from(left).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the wait does not fit a timespec",
        )
    })?;
    match poll(&mut fds, Some(&timeout)) {
        Ok(0) | Err(Errno::INTR) => return Ok(listen::Polled::Nothing),
        Ok(_) => {}
        Err(error) => return Err(io::Error::from(error)),
    }
    match rustix::io::read(&stdin, buf) {
        Ok(0) => Ok(listen::Polled::Closed),
        Ok(read) => Ok(listen::Polled::Bytes(read)),
        Err(Errno::INTR | Errno::AGAIN) => Ok(listen::Polled::Nothing),
        Err(error) => Err(io::Error::from(error)),
    }
}

/// Where the console has no bytes to read: crossterm's console check answers at once, so there is no wait to bound and
/// nothing typed to keep. `off` asks nothing.
///
/// # Errors
///
/// The console's error when it cannot be asked.
#[cfg(not(unix))]
pub(super) fn ask(
    _tty: &Real,
    probe: KeyboardProbe,
    _typeahead: &mut Vec<Msg>,
) -> io::Result<bool> {
    match probe {
        KeyboardProbe::Within(_) => crossterm::terminal::supports_keyboard_enhancement(),
        KeyboardProbe::Off => Ok(false),
    }
}
