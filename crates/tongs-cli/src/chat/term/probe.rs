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

#[cfg(any(unix, test))]
const QUERY: &[u8] = b"\x1b[?u\x1b[c";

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

#[cfg(unix)]
fn read_input(left: Duration, buf: &mut [u8]) -> io::Result<listen::Polled> {
    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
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
